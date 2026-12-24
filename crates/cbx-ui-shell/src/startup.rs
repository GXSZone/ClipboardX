//! Shell controller bootstrap: starts the adaptive event pump and opens the initial floating
//! panel (or parks in capsule/tray standby when launched minimized).
//!
//! Moved verbatim from `shell/mod.rs`; behavior is unchanged.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::process::ExitCode;
use std::rc::{Rc, Weak};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cbx_config::AppPaths;
use cbx_daemon::daemon;
use cbx_daemon::daemon::launch;
use cbx_domain::{SettingsTab, WindowBlurBehavior};
use cbx_runtime::logging;
use cbx_shell_fsm::{
    ExternalContextHoverTracker, HoverAimTracker, IdleReclaimTier, MouseHoldTriggerFsm,
    PanelFocusMode, ShellMachine, TrayRetryState,
};
use cbx_ui_primitives::init_gpui_kit_with_fonts;
use cbx_updater::{begin_startup_session, handle_updater_cli_args};
use gpui_kit::App;

use cbx_runtime::runtime::AppRuntime;
use cbx_ui_core::platform_bridge::{effective_blur_behavior, global_platform_bundle};

use super::{ShellAction, ShellController};
use crate::smoke::{parse_smoke_launch_config, run_smoke_test};

impl ShellController {
    /// Launches the background adaptive event pump and opens the initial floating panel
    /// (or parks quietly in capsule/tray standby when `--minimized` is requested at OS login).
    pub fn start(runtime: Rc<AppRuntime>, start_minimized: bool, cx: &mut App) {
        Self::start_with_initial_settings(runtime, start_minimized, None, cx);
    }

    /// Launches the shell controller, optionally opening directly into a specific settings tab
    /// (used by ephemeral `--ui-worker --open-settings <tab>` spawns from the thin daemon).
    pub fn start_with_initial_settings(
        runtime: Rc<AppRuntime>,
        start_minimized: bool,
        initial_settings_tab: Option<SettingsTab>,
        cx: &mut App,
    ) {
        let (action_tx, action_rx) = mpsc::channel();
        let (tray_menu_tx, tray_menu_rx) = mpsc::channel();
        let (pin_close_tx, pin_close_rx) = mpsc::channel();
        let runtime_for_wake = Rc::clone(&runtime);
        let images = Rc::new(cbx_ui_core::image_registry::ImageRegistry::new(
            runtime.history(),
            runtime.desktop(),
        ));
        let controller = Rc::new(RefCell::new(Self {
            weak_self: Weak::new(),
            runtime,
            images,
            active_window: None,
            main_native_handle: None,
            main_window_hidden: false,
            main_window_opening: false,
            pending_open_settings: None,
            pending_open_standby: false,
            tray_menu_window: None,
            tray_menu_native_handle: None,
            tray_menu_opening: false,
            tray_menu_gen: Rc::new(Cell::new(0)),
            context_popup_window: None,
            context_popup_native_handle: None,
            context_popup_opening: false,
            context_popup_non_activating: false,
            context_popup_gen: Rc::new(Cell::new(0)),
            context_hover_tracker: ExternalContextHoverTracker::new(),
            context_hovered_preview_req: None,
            color_loupe_window: None,
            color_loupe_native_handle: None,
            color_loupe_opening: false,
            color_loupe_gen: Rc::new(Cell::new(0)),
            hover_preview_window: None,
            hover_preview_native_handle: None,
            hover_preview_opening: false,
            hover_preview_visible: false,
            hover_preview_active_target: None,
            hover_preview_last_req: None,
            hover_preview_last_shown_at: None,
            hover_preview_pending: None,
            hover_preview_aim_deferred: false,
            hover_preview_leave_at: None,
            hover_preview_keyboard_pinned: false,
            hover_aim: HoverAimTracker::new(),
            action_rx,
            action_tx,
            tray_menu_rx,
            tray_menu_tx,
            pin_stickers: Vec::new(),
            pin_sticker_seq: 0,
            pin_close_rx,
            pin_close_tx,
            wake_drain: Rc::new(|| {}),
            last_window_focused: false,
            last_any_mouse_down: false,
            awaiting_initial_focus: false,
            panel_focus_mode: PanelFocusMode::PassiveOverlay,
            passive_anchor_target: None,
            panel_opened_at: None,
            blur_started_at: None,
            suppress_focus_expand_until: None,
            suppress_blur_until: Some(Instant::now() + Duration::from_millis(400)),
            quiet_idle_since: None,
            standby_background_dirty_since: None,
            idle_reclaim_tier: IdleReclaimTier::Active,
            startup_trim_at: Some(Instant::now() + Duration::from_millis(450)),
            tray_retry: TrayRetryState::new(),
            last_tray_ignore_next_armed: false,
            capsule_hidden_for_fullscreen: false,
            last_fullscreen_check_at: None,
            last_applied_topmost: None,
            window_bounds_gen: Rc::new(Cell::new(0)),
            window_focus_gen: Rc::new(Cell::new(0)),
            hover_op_gen: Rc::new(Cell::new(0)),
            mouse_hold_fsm: MouseHoldTriggerFsm::new(),
            mouse_hold_epoch: Instant::now(),
            mouse_hold_active: false,
            last_vault_unlocked: false,
            machine: ShellMachine::new(),
        }));
        controller.borrow_mut().weak_self = Rc::downgrade(&controller);

        let async_app = cx.to_async();
        let wake_ctrl = Rc::clone(&controller);
        let wake_pending = Rc::new(Cell::new(false));
        let wake_drain: Rc<dyn Fn()> = Rc::new(move || {
            if wake_pending.replace(true) {
                return;
            }
            let ctrl = Rc::clone(&wake_ctrl);
            let flag = Rc::clone(&wake_pending);
            async_app
                .spawn(async move |cx| {
                    flag.set(false);
                    cx.update(|cx| {
                        ctrl.borrow_mut().drain_pending_actions(cx);
                    });
                })
                .detach();
        });
        controller.borrow_mut().wake_drain = wake_drain;

        let (ext_wake_tx, ext_wake_rx) = crossbeam_channel::bounded::<()>(1);
        let bg_signal = ext_wake_tx.clone();
        // Background runtime wakeups (clipboard capture, storage snapshot publish, OCR, worker IPC)
        // must drain queued events promptly without resetting `quiet_idle_since`; only explicit
        // user interactions emit `ShellAction::WakeStandby`.
        runtime_for_wake.set_ui_wakeup(Arc::new(move || {
            let _ = bg_signal.try_send(());
        }));
        let passive_wake_tx = controller.borrow().action_tx.clone();
        let passive_signal = ext_wake_tx;
        runtime_for_wake
            .platform
            .input
            .set_passive_overlay_wakeup(Some(Arc::new(move || {
                let _ = passive_wake_tx.send(ShellAction::WakeStandby);
                let _ = passive_signal.try_send(());
            })));
        let ext_wake_ctrl = Rc::clone(&controller);
        cx.spawn(async move |cx| {
            loop {
                let rx = ext_wake_rx.clone();
                let ok = cx
                    .background_executor()
                    .spawn(async move { rx.recv().is_ok() })
                    .await;
                if !ok {
                    break;
                }
                cx.update(|cx| {
                    ext_wake_ctrl.borrow_mut().tick(cx);
                });
            }
        })
        .detach();
        controller.borrow_mut().weak_self = Rc::downgrade(&controller);

        if let Some(tab) = initial_settings_tab {
            controller.borrow_mut().show_settings_tab_inline(tab, cx);
        } else if start_minimized {
            let blur_mode = effective_blur_behavior(&controller.borrow().runtime.snapshot_config());
            if blur_mode == WindowBlurBehavior::DockRightCapsule {
                controller.borrow_mut().park_initial_capsule_standby(cx);
            }
        } else {
            controller.borrow_mut().show_panel(cx);
        }

        let pump_ctrl = Rc::clone(&controller);
        cx.spawn(async move |cx| {
            loop {
                let interval = cx.update(|cx| pump_ctrl.borrow().recommended_poll_interval(cx));
                cx.background_executor().timer(interval).await;

                cx.update(|cx| {
                    pump_ctrl.borrow_mut().tick(cx);
                });
            }
        })
        .detach();
    }
}

pub(crate) fn should_preinit_logging_for_cli(args: &[String]) -> bool {
    cbx_config::paths::cli_options(args).any(|(arg, _)| {
        !matches!(
            arg,
            "--data-dir"
                | "--minimized"
                | "--silent"
                | "--background"
                | "--toggle"
                | "--diagnose"
                | "--smoke-test"
                | daemon::INSTALL_GNOME_EXTENSION_CLI_FLAG
                | daemon::UI_WORKER_CLI_FLAG
                | daemon::DAEMON_SMOKE_CLI_FLAG
                | daemon::ISOLATED_SECRET_CLI_FLAG
                | daemon::OPEN_SETTINGS_CLI_FLAG
        ) && !arg.starts_with("--data-dir=")
            && !arg.starts_with("--open-settings=")
    })
}

pub(crate) fn build_gpui_application() -> gpui_kit::Application {
    let app = gpui_kit::application()
        .with_assets(cbx_ui_primitives::AppAssets)
        .with_quit_mode(gpui_kit::QuitMode::Explicit);
    if cbx_ui_core::platform_bridge::should_remember_window_on_launch() {
        app.with_windowing(gpui_kit::WindowingRequest::Headless)
    } else {
        app
    }
}

fn run_ephemeral_ui_worker(worker_args: daemon::UiWorkerLaunchArgs) -> ExitCode {
    let paths = match AppPaths::resolve_default() {
        Ok(p) => p,
        Err(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "ClipboardX UI worker failed to resolve data directory: {err}"
            );
            return ExitCode::FAILURE;
        }
    };
    let log_guard =
        logging::init_logging_at_with_role(&paths.logs_dir, logging::LogProcessRole::UiWorker);
    let runtime = match AppRuntime::bootstrap_ui_worker(paths, worker_args.isolated_local_secret) {
        Ok(rt) => rt,
        Err(err) => {
            tracing::error!(error = %err, "ClipboardX ephemeral UI worker bootstrap failed");
            let _ = writeln!(
                std::io::stderr(),
                "ClipboardX UI worker failed to initialize: {err}"
            );
            return ExitCode::FAILURE;
        }
    };

    let initial_settings = worker_args.initial_settings_tab;
    build_gpui_application().run(move |cx| {
        init_gpui_kit_with_fonts(cx);
        runtime.emit_startup_migration_toast_if_any();
        ShellController::start_with_initial_settings(runtime, false, initial_settings, cx);
    });
    drop(log_guard);
    ExitCode::SUCCESS
}

/// Composition-root entry for the GPUI desktop binary: dispatches early CLI modes, enforces the
/// single-instance lock, optionally hands off to the zero-GPU thin daemon, and boots the GPUI
/// event loop with the resolved runtime.
pub fn run_ui_binary(bin_name: &str) -> ExitCode {
    let Some(cli_args) = launch::startup_args(bin_name) else {
        return ExitCode::SUCCESS;
    };

    if let Some(exit_code) = dispatch_early_cli_modes(&cli_args) {
        return exit_code;
    }

    let helper_log_guard = if should_preinit_logging_for_cli(&cli_args) {
        logging::init_logging()
    } else {
        None
    };
    let platform = global_platform_bundle();
    if let Some(exit_code) = handle_updater_cli_args(&cli_args, platform.system.as_ref()) {
        return exit_code;
    }

    let paste_slot = match launch::parse_cli_paste_slot_or_report(&cli_args) {
        Ok(slot) => slot,
        Err(code) => return code,
    };
    let toggle_requested = daemon::has_flag(&cli_args, "--toggle");
    let start_minimized = daemon::is_start_minimized_requested(&cli_args, toggle_requested);

    let instance_guard = match launch::acquire_or_wake(platform, toggle_requested, paste_slot) {
        launch::SingleInstanceAttempt::Acquired(guard) => guard,
        launch::SingleInstanceAttempt::SignaledExisting => return ExitCode::SUCCESS,
        launch::SingleInstanceAttempt::LockFailed => return ExitCode::FAILURE,
        launch::SingleInstanceAttempt::SignalFailed(err) => {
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
                "ClipboardX failed to resolve data directory: {err_text}"
            );
            if !launch::is_update_handoff_launch(&cli_args)
                && let Ok(fallback) =
                    AppPaths::resolve_for_os(platform.capabilities().os_kind(), |k| {
                        std::env::var_os(k)
                    })
            {
                launch::present_bootstrap_failure_dialog(
                    platform.system.as_ref(),
                    &fallback,
                    &err_text,
                );
            }
            return ExitCode::FAILURE;
        }
    };

    let log_guard = helper_log_guard.or_else(|| logging::init_logging_at(&paths.logs_dir));

    let use_thin_daemon = daemon::should_use_ephemeral_ui_worker(
        &platform.capabilities(),
        std::env::var(daemon::SINGLE_PROCESS_ENV_VAR)
            .ok()
            .as_deref(),
    );
    if use_thin_daemon
        && let Ok(cur_exe) = std::env::current_exe()
        && let Some(daemon_bin) = daemon::resolve_sibling_daemon_binary(&cur_exe)
    {
        drop(log_guard);
        drop(instance_guard);
        let mut cmd = std::process::Command::new(daemon_bin);
        cmd.args(&cli_args[1..]);
        if cmd.spawn().is_ok() {
            return ExitCode::SUCCESS;
        }
        return ExitCode::FAILURE;
    }

    let mut startup_guard = begin_startup_session(&paths.data_dir);
    if startup_guard.should_abort_startup() {
        tracing::error!("invalid ClipboardX update startup request");
        return ExitCode::FAILURE;
    }

    if use_thin_daemon {
        let cli_data_dir = cbx_config::extract_cli_data_dir_arg(&cli_args);
        let exit_code = match launch::run_daemon(
            paths.clone(),
            cli_data_dir.as_deref(),
            start_minimized,
            &mut startup_guard,
            &platform.system,
        ) {
            Ok(code) => code,
            Err(err) => {
                let err_text = err.to_string();
                tracing::error!(error = %err, "ClipboardX thin daemon bootstrap failed");
                let _ = writeln!(std::io::stderr(), "ClipboardX failed to initialize: {err}");
                if !launch::is_update_handoff_launch(&cli_args) {
                    launch::present_bootstrap_failure_dialog(
                        platform.system.as_ref(),
                        &paths,
                        &err_text,
                    );
                }
                return ExitCode::FAILURE;
            }
        };
        drop(startup_guard);
        drop(log_guard);
        drop(instance_guard);
        if let Err(err) = launch::relaunch_if_requested(&cli_args, platform.system.as_ref()) {
            let _ = writeln!(std::io::stderr(), "ClipboardX relaunch failed: {err}");
            return ExitCode::FAILURE;
        }
        return exit_code;
    }

    let runtime = match AppRuntime::bootstrap_with_paths(paths.clone(), || {
        startup_guard
            .mark_opening_data()
            .map_err(cbx_domain::ClipboardXError::from)
    }) {
        Ok(rt) => rt,
        Err(err) => {
            let err_text = err.to_string();
            startup_guard.mark_startup_failed(&err_text);
            tracing::error!(error = %err, "ClipboardX runtime bootstrap failed");
            let _ = writeln!(std::io::stderr(), "ClipboardX failed to initialize: {err}");
            if !launch::is_update_handoff_launch(&cli_args) {
                launch::present_bootstrap_failure_dialog(
                    platform.system.as_ref(),
                    &paths,
                    &err_text,
                );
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

    build_gpui_application().run(move |cx| {
        init_gpui_kit_with_fonts(cx);
        runtime.init_desktop_integrations();
        runtime.emit_startup_migration_toast_if_any();
        ShellController::start(runtime, start_minimized, cx);
        launch::confirm_startup(&mut startup_guard, &platform.system, recovery_notice);
    });

    // Release log file handles and the OS single-instance lock BEFORE spawning any requested
    // relaunch process so the successor acquires the lock and migrates files with zero contention.
    drop(log_guard);
    drop(instance_guard);
    if let Err(err) = launch::relaunch_if_requested(&cli_args, platform.system.as_ref()) {
        let _ = writeln!(std::io::stderr(), "ClipboardX relaunch failed: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}

/// Dispatches early CLI modes (UI worker, one-shot updater/sync, companion bridge, smoke tests).
fn dispatch_early_cli_modes(cli_args: &[String]) -> Option<ExitCode> {
    let worker_args = daemon::parse_ui_worker_args(cli_args);
    if worker_args.is_ui_worker {
        return Some(run_ephemeral_ui_worker(worker_args));
    }
    if daemon::has_flag(cli_args, daemon::CHECK_UPDATE_ONCE_CLI_FLAG) {
        return Some(cbx_runtime::cli_ops::run_check_update_once());
    }
    if daemon::has_flag(cli_args, daemon::SYNC_WEBDAV_ONCE_CLI_FLAG) {
        return Some(cbx_runtime::cli_ops::run_sync_webdav_once(cli_args));
    }
    if daemon::has_flag(cli_args, daemon::INSTALL_GNOME_EXTENSION_CLI_FLAG) {
        return Some(launch::run_install_companion_bridge_cli());
    }

    let smoke_cfg = parse_smoke_launch_config(
        cli_args,
        std::env::var("CLIPBOARDX_SMOKE_TEST").ok().as_deref(),
        std::env::var("CLIPBOARDX_DATA_DIR").ok().as_deref(),
    );
    if daemon::is_daemon_smoke_requested(cli_args) {
        return Some(launch::run_daemon_smoke_test(smoke_cfg.data_dir));
    }
    if smoke_cfg.enabled {
        return Some(run_smoke_test(smoke_cfg.data_dir));
    }
    None
}

#[cfg(test)]
mod tests {
    use cbx_domain::SingleInstanceWakeup;

    #[test]
    fn property_cli_values_never_change_launch_mode_or_relaunch_arguments() {
        for prefix in ["--data-dir", "--open-settings", "--"] {
            for value in [
                "--toggle",
                "--diagnose",
                "--smoke-test",
                "--start-macos-update",
                "--data-dir=wrong",
            ] {
                let args = ["cbx", prefix, value].map(String::from);
                assert!(!cbx_daemon::daemon::has_flag(&args, value), "{args:?}");
                assert!(
                    !crate::smoke::parse_smoke_launch_config(&args, None, None).enabled,
                    "{args:?}"
                );
                assert!(
                    !cbx_daemon::daemon::launch::is_update_handoff_launch(&args),
                    "{args:?}"
                );
                let expected = if prefix == "--data-dir" {
                    &args[1..]
                } else {
                    &[]
                };
                assert_eq!(
                    cbx_daemon::daemon::launch::build_relaunch_args(&args),
                    expected,
                    "{args:?}"
                );
            }
        }
    }

    #[test]
    fn cli_wakeup_signal_and_helper_logging_heuristics_work() {
        assert_eq!(
            cbx_daemon::daemon::launch::wakeup_signal_kind(false, None),
            SingleInstanceWakeup::Wake
        );
        assert_eq!(
            cbx_daemon::daemon::launch::wakeup_signal_kind(true, None),
            SingleInstanceWakeup::Toggle
        );
        for slot in 1u8..=9 {
            assert_eq!(
                cbx_daemon::daemon::launch::wakeup_signal_kind(false, Some(slot)),
                SingleInstanceWakeup::PasteSlot(slot)
            );
            assert_eq!(
                cbx_daemon::daemon::launch::wakeup_signal_kind(true, Some(slot)),
                SingleInstanceWakeup::PasteSlot(slot)
            );
        }

        assert!(!super::should_preinit_logging_for_cli(&[
            "clipboardx".to_owned(),
            "--toggle".to_owned(),
        ]));
        assert!(!super::should_preinit_logging_for_cli(&[
            "clipboardx".to_owned(),
            "--minimized".to_owned(),
        ]));
        assert!(!super::should_preinit_logging_for_cli(&[
            "clipboardx".to_owned(),
            "--diagnose".to_owned(),
        ]));
        assert!(cbx_daemon::daemon::has_flag(
            &["clipboardx".to_owned(), "--diagnose".to_owned(),],
            "--diagnose"
        ));
        assert!(!cbx_daemon::daemon::has_flag(
            &["clipboardx".to_owned(), "--toggle".to_owned(),],
            "--diagnose"
        ));
        assert!(super::should_preinit_logging_for_cli(&[
            "clipboardx".to_owned(),
            "--install-macos-update".to_owned(),
        ]));
    }

    #[test]
    fn format_bootstrap_failure_dialog_includes_error_and_logs_dir() {
        let logs_dir = std::path::Path::new("/tmp/clipboardx/logs");
        let err = "keyring access denied by user";

        let (zh_title, zh_msg, zh_btn) =
            cbx_daemon::daemon::launch::format_bootstrap_failure_dialog("zh-CN", err, logs_dir);
        assert_ne!(zh_title, "app.startup_failed_title");
        assert!(zh_msg.contains(err), "zh message missing error: {zh_msg}");
        assert!(
            zh_msg.contains(&logs_dir.display().to_string()),
            "zh message missing logs_dir: {zh_msg}"
        );
        assert_eq!(zh_btn, "打开日志目录");

        let (en_title, en_msg, en_btn) =
            cbx_daemon::daemon::launch::format_bootstrap_failure_dialog("en-US", err, logs_dir);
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
        assert!(!cbx_daemon::daemon::launch::is_update_handoff_launch(&[
            "clipboardx".to_owned()
        ]));
        assert!(!cbx_daemon::daemon::launch::is_update_handoff_launch(&[
            "clipboardx".to_owned(),
            "--minimized".to_owned(),
        ]));
        assert!(cbx_daemon::daemon::launch::is_update_handoff_launch(&[
            "clipboardx".to_owned(),
            "--start-macos-update".to_owned(),
            "/Applications/Previous.app".to_owned(),
        ]));

        let temp_path = std::env::temp_dir().join(format!(
            "clipboardx_startup_locale_{}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp_path);
        assert_eq!(
            cbx_daemon::daemon::launch::detect_saved_locale(&temp_path),
            "zh-CN"
        );

        let write_ok = std::fs::write(&temp_path, "locale = \"en-US\" # preferred\n[retention]\n");
        assert!(write_ok.is_ok());
        assert_eq!(
            cbx_daemon::daemon::launch::detect_saved_locale(&temp_path),
            "en-US"
        );
        let _ = std::fs::remove_file(&temp_path);
    }
}
