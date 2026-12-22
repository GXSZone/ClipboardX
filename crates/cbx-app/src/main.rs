#![forbid(unsafe_code)]
#![cfg_attr(all(not(test), target_os = "windows"), windows_subsystem = "windows")]

//! ClipboardX GPUI desktop host binary assembling the zero-macro localization engine,
//! rate-limited daily rolling file logger, single-source-of-truth focus driver,
//! dual-layer GPU image registry, single-writer engine runtime, and desktop views.

#[global_allocator]
static GLOBAL_ALLOCATOR: cbx_platform::PlatformAllocator = cbx_platform::platform_allocator();

pub mod daemon;
pub mod diagnose;
pub mod focus_driver;
#[cfg(test)]
mod headless_context_menu_tests;
#[cfg(test)]
mod headless_focus_tests;
#[cfg(test)]
mod headless_passive_overlay_tests;
#[cfg(test)]
mod headless_preview_and_batch_tests;
#[cfg(test)]
mod headless_preview_loader_tests;
#[cfg(test)]
mod headless_switch_tests;
#[cfg(test)]
mod headless_sync_tests;
#[cfg(test)]
mod headless_ui_tests;
pub mod history;
pub mod host;
pub mod i18n;
pub mod image_registry;
pub mod logging;
pub mod platform_bridge;
pub mod runtime;
pub mod settings;
pub mod shell;
pub mod vault;
mod view_ports;
pub mod view_types;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cbx_engine::{AppPaths, ConfigStore};
use cbx_model::{CapturedClipboardEvent, ClipboardPayload, LayoutSpec, UpdateClient, WindowRole};
use cbx_ui_primitives::{AppAssets, ensure_embedded_fonts_registered, init_gpui_kit_with_fonts};
use cbx_updater::{GitHubUpdateClient, begin_startup_session, handle_updater_cli_args};
use gpui_kit::{AppContext, Bounds, QuitMode, WindowBounds, WindowOptions, point, px, size};

use crate::daemon::launch;
use crate::platform_bridge::{
    apply_borderless_window_chrome, global_platform_bundle, mount_borderless_window_root,
    resolve_window_role_app_id, should_remember_window_on_launch, window_shadow_margin,
};
use crate::runtime::AppRuntime;
use crate::shell::{AppWorkspaceView, ShellController};

fn run_check_update_once() -> ExitCode {
    let Ok(paths) = AppPaths::resolve_default() else {
        return ExitCode::FAILURE;
    };
    let caps = global_platform_bundle().capabilities();
    let cfg =
        match ConfigStore::new(paths.config_path).load_existing_readonly_for_os(caps.os_kind()) {
            Ok(Some(cfg)) => cfg,
            // Uninitialized data directory or unreadable/corrupt config MUST fail closed without
            // writing default files or initiating outbound GitHub network requests.
            Ok(None) => return ExitCode::SUCCESS,
            Err(_) => return ExitCode::FAILURE,
        };
    if !cfg.local.background_auto_update {
        crate::runtime::save_or_clear_pending_update(&paths.data_dir, None);
        return ExitCode::SUCCESS;
    }
    let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
    match client.check_latest(cfg.local.update_channel) {
        Ok(Some(info)) => {
            let clean_found = info.version.trim().trim_start_matches(['v', 'V']);
            let is_ignored = cfg
                .local
                .ignored_update_version
                .as_deref()
                .is_some_and(|ign| {
                    ign.trim()
                        .trim_start_matches(['v', 'V'])
                        .eq_ignore_ascii_case(clean_found)
                });
            if is_ignored {
                crate::runtime::save_or_clear_pending_update(&paths.data_dir, None);
            } else {
                crate::runtime::save_or_clear_pending_update(&paths.data_dir, Some(&info));
            }
            ExitCode::SUCCESS
        }
        Ok(None) => {
            crate::runtime::save_or_clear_pending_update(&paths.data_dir, None);
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::FAILURE,
    }
}

fn run_sync_webdav_once(cli_args: &[String]) -> ExitCode {
    let Ok(paths) = AppPaths::resolve_default() else {
        return ExitCode::FAILURE;
    };
    let platform = global_platform_bundle();
    let caps = platform.capabilities();
    let Ok(mut cfg) =
        ConfigStore::new(paths.config_path.clone()).load_or_default_for_os(caps.os_kind())
    else {
        return ExitCode::FAILURE;
    };
    cfg.normalize_legacy_fields();
    let trigger = cli_args
        .iter()
        .find_map(|arg| arg.strip_prefix("--sync-trigger="))
        .map(|raw| match raw.trim() {
            "mutation" => cbx_sync::WebDavSyncTrigger::AutoMutation,
            "summon" => cbx_sync::WebDavSyncTrigger::PanelSummon,
            _ => cbx_sync::WebDavSyncTrigger::AutoPeriodic,
        })
        .unwrap_or(cbx_sync::WebDavSyncTrigger::AutoPeriodic);
    let direction = cli_args
        .iter()
        .find_map(|arg| arg.strip_prefix("--sync-direction="))
        .map(|raw| match raw.trim() {
            "push" => cbx_sync::SyncDirection::PushOnly,
            "pull" => cbx_sync::SyncDirection::PullOnly,
            _ => cbx_sync::SyncDirection::Bidirectional,
        })
        .unwrap_or(cbx_sync::SyncDirection::Bidirectional);
    match crate::host::storage_worker::run_webdav_sync_once_headless(
        &paths, &cfg, &caps, trigger, direction,
    ) {
        Ok(Some(report)) => {
            let _ = writeln!(std::io::stdout(), "pulled={}", report.pulled_events);
            ExitCode::SUCCESS
        }
        Ok(None) => {
            let _ = writeln!(std::io::stdout(), "pulled=0");
            ExitCode::SUCCESS
        }
        Err(cbx_sync::SyncError::RateLimited {
            retry_after_secs, ..
        }) => {
            let _ = writeln!(std::io::stdout(), "retry_after={retry_after_secs}");
            ExitCode::FAILURE
        }
        Err(_) => ExitCode::FAILURE,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SmokeLaunchConfig {
    enabled: bool,
    data_dir: Option<PathBuf>,
}

fn parse_smoke_launch_config(
    args: &[String],
    env_smoke: Option<&str>,
    env_data_dir: Option<&str>,
) -> SmokeLaunchConfig {
    let cli_smoke = daemon::has_flag(args, "--smoke-test");
    let env_smoke_on = env_smoke.is_some_and(|v| {
        let trimmed = v.trim();
        trimmed == "1"
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("yes")
    });

    let cli_data_dir = cbx_engine::extract_cli_data_dir_arg(args);
    let data_dir = cli_data_dir.or_else(|| {
        env_data_dir
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
    });

    SmokeLaunchConfig {
        enabled: cli_smoke || env_smoke_on,
        data_dir,
    }
}

fn run_smoke_test(data_dir_override: Option<PathBuf>) -> ExitCode {
    let (data_dir, _cleanup_guard) = launch::smoke_dir(data_dir_override, "clipboardx_smoke");
    let completed = launch::smoke_watchdog(
        "clipboardx-smoke-watchdog",
        25,
        "CLIPBOARDX_SMOKE_TIMEOUT: native startup smoke test did not finish within 25s",
    );

    let paths = AppPaths::from_root(data_dir);
    let runtime = match AppRuntime::bootstrap_smoke(paths) {
        Ok(rt) => rt,
        Err(err) => {
            completed.store(true, Ordering::Release);
            let _ = writeln!(std::io::stderr(), "CLIPBOARDX_SMOKE_BOOTSTRAP_ERR: {err}");
            return ExitCode::FAILURE;
        }
    };

    let smoke_event = smoke_test_event();
    if let Err(err) = runtime.engine.ingest_event(smoke_event) {
        completed.store(true, Ordering::Release);
        runtime.shutdown_gracefully();
        runtime.engine.shutdown();
        let _ = writeln!(std::io::stderr(), "CLIPBOARDX_SMOKE_STORAGE_ERR: {err}");
        return ExitCode::FAILURE;
    }

    let ok_flag = Arc::new(AtomicBool::new(false));
    let ok_in_app = Arc::clone(&ok_flag);
    let completed_in_app = Arc::clone(&completed);

    build_gpui_application().run(move |cx| {
        init_gpui_kit_with_fonts(cx);

        if runtime.capabilities().uses_native_tray_menu {
            if !runtime.ensure_tray_created() {
                let _ = writeln!(
                    std::io::stderr(),
                    "CLIPBOARDX_SMOKE_TRAY_ERR: tray creation failed"
                );
                completed_in_app.store(true, Ordering::Release);
                runtime.shutdown_gracefully();
                runtime.engine.shutdown();
                cx.spawn(async move |cx| cx.update(|cx| cx.quit())).detach();
                return;
            }
            let _ = runtime.toggle_pause();
            let _ = runtime.toggle_pause();
            runtime.ignore_next_copy();
        }

        let active_handle: Rc<std::cell::RefCell<Option<gpui_kit::AnyWindowHandle>>> =
            Rc::new(std::cell::RefCell::new(None));
        let active_native: Rc<std::cell::Cell<Option<cbx_platform_shared::NativeWindowHandle>>> =
            Rc::new(std::cell::Cell::new(None));
        let finish_once = Arc::new(AtomicBool::new(false));
        let finish: SmokeFinish = {
            let finish_once = Arc::clone(&finish_once);
            let ok_flag = Arc::clone(&ok_in_app);
            let completed = Arc::clone(&completed_in_app);
            let rt = Rc::clone(&runtime);
            let active_handle = Rc::clone(&active_handle);
            let active_native = Rc::clone(&active_native);
            Rc::new(move |cx: &mut gpui_kit::App| {
                if finish_once.swap(true, Ordering::AcqRel) {
                    return;
                }
                if let Some(handle) = active_handle.borrow_mut().take() {
                    let _ = handle.update(cx, |_, window, _| {
                        window.remove_window();
                    });
                }
                if let Some(expected) = active_native.take() {
                    rt.platform
                        .window_frame
                        .unbind_window_role(WindowRole::Main, Some(expected));
                }
                rt.shutdown_gracefully();
                rt.engine.shutdown();
                ok_flag.store(true, Ordering::Release);
                completed.store(true, Ordering::Release);
                cx.quit();
            })
        };

        // Exercise both resident window hide/show reuse and full close -> async DestroyWindow -> reopen
        // lifecycles on live native windows.
        spawn_smoke_window_lifecycle(
            cx,
            &runtime,
            &completed_in_app,
            &finish,
            &active_handle,
            &active_native,
        );
    });

    completed.store(true, Ordering::Release);
    if ok_flag.load(Ordering::Acquire) {
        let _ = writeln!(std::io::stdout(), "CLIPBOARDX_SMOKE_OK");
        ExitCode::SUCCESS
    } else {
        let _ = writeln!(
            std::io::stderr(),
            "CLIPBOARDX_SMOKE_FAILED: GPUI application exited before window verification completed"
        );
        ExitCode::FAILURE
    }
}

fn smoke_test_event() -> CapturedClipboardEvent {
    CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: "ClipboardX smoke check".to_owned(),
        },
        native_formats: Vec::new(),
        source_app_name: Some("SmokeTest".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: 1_700_000_000_000,
    }
}

fn smoke_window_options(compositor: &str) -> WindowOptions {
    apply_borderless_window_chrome(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(32.0), px(32.0)),
                size(px(680.0), px(420.0)),
            ))),
            app_id: resolve_window_role_app_id(compositor, WindowRole::Main),
            focus: false,
            show: true,
            kind: crate::platform_bridge::main_panel_window_kind(),
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        compositor,
    )
}

type SmokeFinish = Rc<dyn Fn(&mut gpui_kit::App)>;

fn spawn_smoke_window_lifecycle(
    cx: &mut gpui_kit::App,
    runtime: &Rc<AppRuntime>,
    completed: &Arc<AtomicBool>,
    finish: &SmokeFinish,
    active_handle: &Rc<std::cell::RefCell<Option<gpui_kit::AnyWindowHandle>>>,
    active_native: &Rc<std::cell::Cell<Option<cbx_platform_shared::NativeWindowHandle>>>,
) {
    let finish_cycle = Rc::clone(finish);
    let active_for_cycle = Rc::clone(active_handle);
    let native_for_cycle = Rc::clone(active_native);
    let rt_for_cycle = Rc::clone(runtime);
    let completed_fail = Arc::clone(completed);
    let compositor = cx.compositor_name().to_owned();
    cx.spawn(async move |cx| {
        let rt_first = Rc::clone(&rt_for_cycle);
        let native_first = Rc::clone(&native_for_cycle);
        let first_task = cx.update(|cx| {
            ensure_embedded_fonts_registered(cx);
            cx.open_window(smoke_window_options(&compositor), move |window, cx| {
                native_first.set(crate::platform_bridge::bind_gpui_frame_window_role(
                    &rt_first.platform,
                    WindowRole::Main,
                    window,
                ));
                let scale = window.scale_factor().max(0.5);
                rt_first
                    .platform
                    .window_frame
                    .configure_custom_shadow_window(
                        (window_shadow_margin() * scale).round() as i32,
                        (LayoutSpec::WINDOW_RADIUS * scale).round() as i32,
                    );
                let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt_first, window, cx));
                mount_borderless_window_root(view, LayoutSpec::WINDOW_RADIUS, window, cx)
            })
        });

        let Ok(first_handle) = first_task.await else {
            completed_fail.store(true, Ordering::Release);
            cx.update(|cx| {
                rt_for_cycle.shutdown_gracefully();
                rt_for_cycle.engine.shutdown();
                cx.quit();
            });
            return;
        };
        *active_for_cycle.borrow_mut() = Some(first_handle.into());
        let _ = rt_for_cycle
            .platform
            .window_frame
            .apply_main_window_visual_bounds(48, 48, 680, 420, None);

        cx.background_executor()
            .timer(Duration::from_millis(80))
            .await;
        if rt_for_cycle
            .platform
            .window_frame
            .set_main_window_visible(false)
        {
            cx.background_executor()
                .timer(Duration::from_millis(60))
                .await;
            let _ = rt_for_cycle
                .platform
                .window_frame
                .set_main_window_visible(true);
        }

        cx.background_executor()
            .timer(Duration::from_millis(80))
            .await;
        cx.update(|cx| {
            if let Some(handle) = active_for_cycle.borrow_mut().take() {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }
            if let Some(expected) = native_for_cycle.take() {
                rt_for_cycle
                    .platform
                    .window_frame
                    .unbind_window_role(WindowRole::Main, Some(expected));
            }
        });

        cx.background_executor()
            .timer(Duration::from_millis(160))
            .await;

        // Exercise the live OS allocator and working-set reclaim paths (macOS
        // `std::alloc::System` `malloc_zone_pressure_relief(NULL, 0)`, Linux `/proc/self/smaps`
        // `MADV_DONTNEED`/`MADV_PAGEOUT`, and Windows `mi_collect` + `K32EmptyWorkingSet`)
        // before reopening a second native window so any RELRO/GOT/ABI/heap corruption fails CI
        // immediately.
        rt_for_cycle.reclaim_storage_memory();
        rt_for_cycle.platform.system.trim_allocator_caches();
        rt_for_cycle.platform.system.trim_process_working_set();

        let second_task = cx.update(|cx| {
            let rt_second = Rc::clone(&rt_for_cycle);
            let native_second = Rc::clone(&native_for_cycle);
            let comp = cx.compositor_name().to_owned();
            cx.open_window(smoke_window_options(&comp), move |window, cx| {
                native_second.set(crate::platform_bridge::bind_gpui_frame_window_role(
                    &rt_second.platform,
                    WindowRole::Main,
                    window,
                ));
                let scale = window.scale_factor().max(0.5);
                rt_second
                    .platform
                    .window_frame
                    .configure_custom_shadow_window(
                        (window_shadow_margin() * scale).round() as i32,
                        (LayoutSpec::WINDOW_RADIUS * scale).round() as i32,
                    );
                let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt_second, window, cx));
                mount_borderless_window_root(view, LayoutSpec::WINDOW_RADIUS, window, cx)
            })
        });

        match second_task.await {
            Ok(second_handle) => {
                let any_second: gpui_kit::AnyWindowHandle = second_handle.into();
                *active_for_cycle.borrow_mut() = Some(any_second);
                let finish_on_second = Rc::clone(&finish_cycle);
                cx.update(|cx| {
                    let _ = any_second.update(cx, |_, window, _| {
                        window.refresh();
                        window.on_next_frame(move |_, cx| {
                            finish_on_second(cx);
                        });
                    });
                });
            }
            Err(_) => {
                cx.update(|cx| {
                    finish_cycle(cx);
                });
                return;
            }
        }

        cx.background_executor()
            .timer(Duration::from_millis(700))
            .await;
        cx.update(|cx| {
            finish_cycle(cx);
        });
    })
    .detach();
}

fn should_preinit_logging_for_cli(args: &[String]) -> bool {
    cbx_engine::paths::cli_options(args).any(|(arg, _)| {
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

fn build_gpui_application() -> gpui_kit::Application {
    let app = gpui_kit::application()
        .with_assets(AppAssets)
        .with_quit_mode(QuitMode::Explicit);
    if should_remember_window_on_launch() {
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

fn main() -> ExitCode {
    let Some(cli_args) = launch::startup_args() else {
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
        let cli_data_dir = cbx_engine::extract_cli_data_dir_arg(&cli_args);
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
            .map_err(cbx_model::ClipboardXError::from)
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
        return Some(run_check_update_once());
    }
    if daemon::has_flag(cli_args, daemon::SYNC_WEBDAV_ONCE_CLI_FLAG) {
        return Some(run_sync_webdav_once(cli_args));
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
    use std::path::PathBuf;

    use cbx_model::SingleInstanceWakeup;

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
                assert!(!super::daemon::has_flag(&args, value), "{args:?}");
                assert!(
                    !super::parse_smoke_launch_config(&args, None, None).enabled,
                    "{args:?}"
                );
                assert!(!super::launch::is_update_handoff_launch(&args), "{args:?}");
                let expected = if prefix == "--data-dir" {
                    &args[1..]
                } else {
                    &[]
                };
                assert_eq!(
                    super::launch::build_relaunch_args(&args),
                    expected,
                    "{args:?}"
                );
            }
        }
    }

    #[test]
    fn cli_wakeup_signal_and_helper_logging_heuristics_work() {
        assert_eq!(
            super::launch::wakeup_signal_kind(false, None),
            SingleInstanceWakeup::Wake
        );
        assert_eq!(
            super::launch::wakeup_signal_kind(true, None),
            SingleInstanceWakeup::Toggle
        );
        for slot in 1u8..=9 {
            assert_eq!(
                super::launch::wakeup_signal_kind(false, Some(slot)),
                SingleInstanceWakeup::PasteSlot(slot)
            );
            assert_eq!(
                super::launch::wakeup_signal_kind(true, Some(slot)),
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
        assert!(super::daemon::has_flag(
            &["clipboardx".to_owned(), "--diagnose".to_owned(),],
            "--diagnose"
        ));
        assert!(!super::daemon::has_flag(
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
            super::launch::format_bootstrap_failure_dialog("zh-CN", err, logs_dir);
        assert_ne!(zh_title, "app.startup_failed_title");
        assert!(zh_msg.contains(err), "zh message missing error: {zh_msg}");
        assert!(
            zh_msg.contains(&logs_dir.display().to_string()),
            "zh message missing logs_dir: {zh_msg}"
        );
        assert_eq!(zh_btn, "打开日志目录");

        let (en_title, en_msg, en_btn) =
            super::launch::format_bootstrap_failure_dialog("en-US", err, logs_dir);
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
        assert!(!super::launch::is_update_handoff_launch(&[
            "clipboardx".to_owned()
        ]));
        assert!(!super::launch::is_update_handoff_launch(&[
            "clipboardx".to_owned(),
            "--minimized".to_owned(),
        ]));
        assert!(super::launch::is_update_handoff_launch(&[
            "clipboardx".to_owned(),
            "--start-macos-update".to_owned(),
            "/Applications/Previous.app".to_owned(),
        ]));

        let temp_path = std::env::temp_dir().join(format!(
            "clipboardx_startup_locale_{}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp_path);
        assert_eq!(super::launch::detect_saved_locale(&temp_path), "zh-CN");

        let write_ok = std::fs::write(&temp_path, "locale = \"en-US\" # preferred\n[retention]\n");
        assert!(write_ok.is_ok());
        assert_eq!(super::launch::detect_saved_locale(&temp_path), "en-US");
        let _ = std::fs::remove_file(&temp_path);
    }

    #[test]
    fn smoke_launch_config_parses_cli_and_env_overrides() {
        let disabled = super::parse_smoke_launch_config(&["clipboardx".to_owned()], None, None);
        assert!(!disabled.enabled);
        assert!(disabled.data_dir.is_none());

        let cli = super::parse_smoke_launch_config(
            &[
                "clipboardx".to_owned(),
                "--smoke-test".to_owned(),
                "--data-dir".to_owned(),
                "/tmp/cbx-smoke".to_owned(),
            ],
            None,
            None,
        );
        assert!(cli.enabled);
        assert_eq!(cli.data_dir, Some(PathBuf::from("/tmp/cbx-smoke")));

        let env_cfg = super::parse_smoke_launch_config(
            &["clipboardx".to_owned()],
            Some("1"),
            Some("/tmp/env-smoke"),
        );
        assert!(env_cfg.enabled);
        assert_eq!(env_cfg.data_dir, Some(PathBuf::from("/tmp/env-smoke")));

        assert!(!super::should_preinit_logging_for_cli(&[
            "clipboardx".to_owned(),
            "--smoke-test".to_owned(),
            "--data-dir=/tmp/cbx".to_owned(),
        ]));
        assert!(!super::should_preinit_logging_for_cli(&[
            "clipboardx".to_owned(),
            "--data-dir".to_owned(),
            "/tmp/cbx".to_owned(),
            "--minimized".to_owned(),
        ]));
        assert_eq!(
            super::launch::build_relaunch_args(&[
                "clipboardx".to_owned(),
                "--minimized".to_owned(),
                "--data-dir".to_owned(),
                "/mnt/d/cbx".to_owned(),
                "--toggle".to_owned(),
            ]),
            vec!["--data-dir".to_owned(), "/mnt/d/cbx".to_owned()]
        );
    }
}
