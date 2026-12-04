#![forbid(unsafe_code)]
#![cfg_attr(all(not(test), target_os = "windows"), windows_subsystem = "windows")]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod history;
mod icons;
mod settings;
mod shell;
mod state;
mod theme;
mod vault;

use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;

use clipboardx_core::AppPaths;
use clipboardx_ocr::native_provider;
use clipboardx_updater::{UpdateRecoveryNotice, begin_startup_session, handle_updater_cli_args};
use gpui_kit::QuitMode;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

use crate::shell::ShellController;
use crate::state::AppRuntime;

rust_i18n::i18n!("../../locales", fallback = "zh-CN");

fn build_rolling_log_appender(
    logs_dir: &Path,
) -> Option<tracing_appender::rolling::RollingFileAppender> {
    tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("clipboardx.log")
        .max_log_files(7)
        .build(logs_dir)
        .ok()
}

fn init_logging() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let paths = AppPaths::resolve_default().ok()?;
    let _ = std::fs::create_dir_all(&paths.logs_dir);
    let appender = build_rolling_log_appender(&paths.logs_dir)?;
    let (non_blocking, guard) = tracing_appender::non_blocking(appender);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(non_blocking))
        .try_init();

    Some(guard)
}

fn run_native_ocr_worker_and_exit() -> ! {
    let mut png_bytes = Vec::new();
    let exit_code = match std::io::stdin().read_to_end(&mut png_bytes) {
        Ok(_) => match native_provider().recognize_png(&png_bytes, None) {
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
    let title = rust_i18n::t!("settings.about.recovery_title");
    let message = rust_i18n::t!(
        "settings.about.recovery_message",
        error = notice.error_message,
        path = notice.retained_previous_path.display()
    );
    let reveal = rust_i18n::t!("settings.about.recovery_reveal");
    match clipboardx_platform::show_native_confirm_dialog(&title, &message, &reveal) {
        Ok(true) => {
            if let Err(err) = notice.reveal_retained_backup() {
                tracing::warn!(error = %err, "could not reveal previous ClipboardX application");
            }
        }
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(error = %err, "could not display ClipboardX update recovery dialog");
        }
    }
}

fn detect_saved_locale(config_path: &Path) -> &'static str {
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

fn format_bootstrap_failure_dialog(
    locale: &str,
    error_message: &str,
    logs_dir: &Path,
) -> (String, String, String) {
    let logs_display = logs_dir.display().to_string();
    let title = rust_i18n::t!("app.startup_failed_title", locale = locale).into_owned();
    let message = rust_i18n::t!(
        "app.startup_failed_message",
        locale = locale,
        error = error_message,
        logs_dir = logs_display
    )
    .into_owned();
    let open_logs = rust_i18n::t!("app.startup_failed_open_logs", locale = locale).into_owned();
    (title, message, open_logs)
}

fn present_bootstrap_failure_dialog(paths: &AppPaths, error_message: &str) {
    let locale = detect_saved_locale(&paths.config_path);
    rust_i18n::set_locale(locale);
    let (title, message, open_logs_label) =
        format_bootstrap_failure_dialog(locale, error_message, &paths.logs_dir);
    match clipboardx_platform::show_native_confirm_dialog(&title, &message, &open_logs_label) {
        Ok(true) => {
            let _ = std::fs::create_dir_all(&paths.logs_dir);
            if let Err(err) =
                clipboardx_platform::reveal_file_in_os(&paths.logs_dir.to_string_lossy())
            {
                tracing::warn!(error = %err, "could not open ClipboardX logs directory");
            }
        }
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(error = %err, "could not display ClipboardX startup failure dialog");
        }
    }
}

fn is_update_handoff_launch(args: &[String]) -> bool {
    args.iter().skip(1).any(|arg| arg == "--start-macos-update")
}

fn should_preinit_logging_for_cli(args: &[String]) -> bool {
    args.iter()
        .skip(1)
        .any(|arg| arg != "--minimized" && arg != "--silent" && arg != "--toggle")
}

fn wakeup_signal_kind(toggle_requested: bool) -> clipboardx_platform::SingleInstanceWakeup {
    if toggle_requested {
        clipboardx_platform::SingleInstanceWakeup::Toggle
    } else {
        clipboardx_platform::SingleInstanceWakeup::Wake
    }
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--native-ocr-worker")) {
        run_native_ocr_worker_and_exit();
    }

    let cli_args: Vec<String> = std::env::args().collect();
    let _helper_log_guard = if should_preinit_logging_for_cli(&cli_args) {
        init_logging()
    } else {
        None
    };
    if let Some(exit_code) = handle_updater_cli_args(&cli_args) {
        return exit_code;
    }

    let toggle_requested = cli_args.iter().skip(1).any(|arg| arg == "--toggle");
    let start_minimized = !toggle_requested
        && cli_args
            .iter()
            .skip(1)
            .any(|arg| arg == "--minimized" || arg == "--silent");

    let Some(_instance_guard) = clipboardx_platform::try_acquire_single_instance() else {
        if let Ok(paths) = AppPaths::resolve_default() {
            let _ = clipboardx_platform::send_single_instance_wakeup(
                &paths.data_dir,
                wakeup_signal_kind(toggle_requested),
            );
        }
        return ExitCode::SUCCESS;
    };

    let _log_guard = _helper_log_guard.or_else(init_logging);

    let paths = match AppPaths::resolve_default() {
        Ok(paths) => paths,
        Err(err) => {
            tracing::error!(error = %err, "failed to resolve ClipboardX data directory");
            eprintln!("ClipboardX failed to resolve data directory: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut startup_guard = begin_startup_session(&paths.data_dir);
    if startup_guard.should_abort_startup() {
        tracing::error!("invalid ClipboardX update startup request");
        return ExitCode::FAILURE;
    }

    let runtime = match AppRuntime::bootstrap(|| {
        startup_guard
            .mark_opening_data()
            .map_err(clipboardx_model::ClipboardXError::from)
    }) {
        Ok(rt) => rt,
        Err(err) => {
            let err_text = err.to_string();
            startup_guard.mark_startup_failed(&err_text);
            tracing::error!(error = %err, "ClipboardX runtime bootstrap failed");
            eprintln!("ClipboardX failed to initialize: {err}");
            if !is_update_handoff_launch(&cli_args) {
                present_bootstrap_failure_dialog(&paths, &err_text);
            }
            return ExitCode::FAILURE;
        }
    };

    let recovery_notice = startup_guard.take_recovery_notice();

    tracing::info!(
        start_minimized,
        toggle_requested,
        "ClipboardX runtime initialized; starting GPUI event loop"
    );

    gpui_kit::application()
        .with_assets(crate::icons::AppAssets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            crate::theme::register_embedded_fonts(cx);
            runtime.init_desktop_integrations();
            if crate::shell::policy::should_remember_window_on_launch() {
                clipboardx_platform::remember_own_window_hwnd();
            }
            ShellController::start(runtime, start_minimized, cx);
            startup_guard.confirm_startup_ready();
            if let Some(notice) = recovery_notice {
                std::thread::spawn(move || present_update_recovery_notice(&notice));
            }
        });

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    fn extract_yaml_leaf_keys(yaml: &str) -> BTreeSet<String> {
        let mut stack: Vec<(usize, String)> = Vec::new();
        let mut keys = BTreeSet::new();
        for raw_line in yaml.lines() {
            let trimmed_end = raw_line.trim_end();
            let trimmed = trimmed_end.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = trimmed_end.len() - trimmed.len();
            let Some((key_part, val_part)) = trimmed.split_once(':') else {
                continue;
            };
            let key = key_part.trim().to_owned();
            while stack.last().is_some_and(|(d, _)| *d >= indent) {
                stack.pop();
            }
            let val = val_part.trim();
            if val.is_empty() {
                stack.push((indent, key));
            } else {
                let mut full = Vec::with_capacity(stack.len() + 1);
                for (_, seg) in &stack {
                    full.push(seg.as_str());
                }
                full.push(key.as_str());
                keys.insert(full.join("."));
                assert!(
                    val != "\"\"" && val != "''",
                    "locale value must not be empty for key {}",
                    full.join(".")
                );
            }
        }
        keys
    }

    #[test]
    fn i18n_loads_both_locales_and_translates_keys() {
        let locales = rust_i18n::available_locales!();
        assert!(locales.iter().any(|l| l == "zh-CN"));
        assert!(locales.iter().any(|l| l == "en-US"));

        rust_i18n::set_locale("zh-CN");
        assert_ne!(rust_i18n::t!("search.placeholder"), "search.placeholder");
        assert_eq!(rust_i18n::t!("filter.all"), "全部");

        rust_i18n::set_locale("en-US");
        assert_eq!(rust_i18n::t!("filter.all"), "All");
        rust_i18n::set_locale("zh-CN");
    }

    #[test]
    fn zh_and_en_locale_yaml_keys_match_one_to_one() {
        let zh = include_str!("../../../locales/zh-CN.yml");
        let en = include_str!("../../../locales/en-US.yml");
        let zh_keys = extract_yaml_leaf_keys(zh);
        let en_keys = extract_yaml_leaf_keys(en);
        assert!(!zh_keys.is_empty());
        let missing_in_en: Vec<_> = zh_keys.difference(&en_keys).collect();
        let missing_in_zh: Vec<_> = en_keys.difference(&zh_keys).collect();
        assert!(
            missing_in_en.is_empty() && missing_in_zh.is_empty(),
            "locale key mismatch: missing_in_en={missing_in_en:?}, missing_in_zh={missing_in_zh:?}"
        );
    }

    #[test]
    fn cli_wakeup_signal_and_helper_logging_heuristics_work() {
        assert_eq!(
            super::wakeup_signal_kind(false),
            clipboardx_platform::SingleInstanceWakeup::Wake
        );
        assert_eq!(
            super::wakeup_signal_kind(true),
            clipboardx_platform::SingleInstanceWakeup::Toggle
        );

        assert!(!super::should_preinit_logging_for_cli(&[
            "ClipboardX".to_owned(),
            "--toggle".to_owned(),
        ]));
        assert!(!super::should_preinit_logging_for_cli(&[
            "ClipboardX".to_owned(),
            "--minimized".to_owned(),
        ]));
        assert!(super::should_preinit_logging_for_cli(&[
            "ClipboardX".to_owned(),
            "--install-macos-update".to_owned(),
        ]));
    }

    #[test]
    fn format_bootstrap_failure_dialog_includes_error_and_logs_dir() {
        let logs_dir = std::path::Path::new("/tmp/clipboardx/logs");
        let err = "keyring access denied by user";

        let (zh_title, zh_msg, zh_btn) =
            super::format_bootstrap_failure_dialog("zh-CN", err, logs_dir);
        assert_ne!(zh_title, "app.startup_failed_title");
        assert!(zh_msg.contains(err), "zh message missing error: {zh_msg}");
        assert!(
            zh_msg.contains(&logs_dir.display().to_string()),
            "zh message missing logs_dir: {zh_msg}"
        );
        assert_eq!(zh_btn, "打开日志目录");

        let (en_title, en_msg, en_btn) =
            super::format_bootstrap_failure_dialog("en-US", err, logs_dir);
        assert_ne!(en_title, "app.startup_failed_title");
        assert!(en_msg.contains(err), "en message missing error: {en_msg}");
        assert!(
            en_msg.contains(&logs_dir.display().to_string()),
            "en message missing logs_dir: {en_msg}"
        );
        assert_eq!(en_btn, "Open Logs Folder");
    }

    #[test]
    fn update_handoff_and_saved_locale_detection_work() {
        assert!(!super::is_update_handoff_launch(&["ClipboardX".to_owned()]));
        assert!(!super::is_update_handoff_launch(&[
            "ClipboardX".to_owned(),
            "--minimized".to_owned(),
        ]));
        assert!(super::is_update_handoff_launch(&[
            "ClipboardX".to_owned(),
            "--start-macos-update".to_owned(),
            "/Applications/Previous.app".to_owned(),
        ]));

        let temp_path = std::env::temp_dir().join(format!(
            "clipboardx_startup_locale_{}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp_path);
        assert_eq!(super::detect_saved_locale(&temp_path), "zh-CN");

        let write_ok = std::fs::write(&temp_path, "locale = \"en-US\" # preferred\n[retention]\n");
        assert!(write_ok.is_ok());
        assert_eq!(super::detect_saved_locale(&temp_path), "en-US");
        let _ = std::fs::remove_file(&temp_path);
    }

    #[test]
    fn rolling_log_appender_builder_creates_bounded_daily_writer() {
        let dir = std::env::temp_dir().join(format!(
            "clipboardx_log_builder_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let appender = super::build_rolling_log_appender(&dir);
        assert!(appender.is_some());
        drop(appender);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
