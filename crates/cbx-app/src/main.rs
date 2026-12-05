#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! ClipboardX desktop application entry point (pure-safe, OS-agnostic GPUI host).

mod config_store;
mod focus_driver;
mod i18n;
mod image_registry;
mod runtime;
mod views;

use std::rc::Rc;

use cbx_ui_primitives::{CbxAssetSource, UiScale, register_embedded_fonts};
use gpui_kit::{
    App, AppContext, Bounds, WindowBackgroundAppearance, WindowBounds, WindowOptions, size,
};

use crate::runtime::AppRuntime;
use crate::views::ClipboardXApp;

fn main() {
    init_logging();

    let args: Vec<String> = std::env::args().collect();
    let smoke_test = args.iter().any(|a| a == "--smoke-test");
    let cli_data_dir = args
        .windows(2)
        .find(|w| w[0] == "--data-dir")
        .map(|w| std::path::PathBuf::from(&w[1]));
    let isolated_local = smoke_test
        || cli_data_dir.is_some()
        || std::env::var("CLIPBOARDX_DATA_DIR")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
    let data_dir = cli_data_dir.unwrap_or_else(config_store::resolve_data_dir);

    let runtime = match AppRuntime::bootstrap_with_dir(data_dir.clone(), isolated_local) {
        Ok(Some(rt)) => Rc::new(rt),
        Ok(None) => {
            // Secondary instance already signaled primary instance via zero-polling IPC.
            return;
        }
        Err(err) => {
            tracing::error!(error = %err, "ClipboardX runtime bootstrap failed");
            let platform = cbx_platform_bundle::PlatformBundle::native();
            platform
                .system
                .show_fatal_startup_dialog("ClipboardX 启动失败", &err, &data_dir);
            return;
        }
    };

    if smoke_test {
        let snap = runtime.snapshot();
        tracing::info!(
            rows = snap.rows.len(),
            scale = snap.config.ui_scale_percent,
            "ClipboardX smoke-test bootstrap succeeded"
        );
        return;
    }

    let initial_scale = UiScale::from_config(&runtime.snapshot().config);
    let win_w = initial_scale.px(720.0);
    let win_h = initial_scale.px(500.0);

    gpui_kit::application()
        .with_assets(CbxAssetSource)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            register_embedded_fonts(cx);

            let bounds = Bounds::centered(None, size(win_w, win_h), cx);
            let rt = Rc::clone(&runtime);
            let _ = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: None,
                    window_background: WindowBackgroundAppearance::Transparent,
                    is_movable: true,
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| ClipboardXApp::new(rt, window, cx)),
            );
            cx.activate(true);
        });
}

fn init_logging() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();
}
