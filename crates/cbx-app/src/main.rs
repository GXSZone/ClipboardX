#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! ClipboardX desktop application entry point (pure-safe, OS-agnostic GPUI host).
//!
//! Hosts the zero-polling `UiSignal` pump at the `App` lifetime level so `AutoHide` can
//! completely destroy the GPUI window and DXGI/Metal swapchain while idle (~2 MiB working set)
//! and recreate it instantaneously on hotkey, tray, or single-instance wakeup signals.

mod config_store;
mod focus_driver;
mod i18n;
mod image_registry;
mod runtime;
mod views;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use cbx_model::{HotkeyEventKind, TrayEvent, TrayMenuAction};
use cbx_ui_primitives::{CbxAssetSource, UiScale, register_embedded_fonts};
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, WindowBackgroundAppearance,
    WindowBounds, WindowOptions, size,
};

use crate::runtime::{AppRuntime, UiSignal};
use crate::views::{ClipboardXApp, InitialPanelAction};

const POST_HIDE_SWAPCHAIN_RECLAIM_DELAY: Duration = Duration::from_millis(500);
const POST_HIDE_DEEP_RECLAIM_DELAY: Duration = Duration::from_secs(15);

type ActiveWindowSlot = Rc<RefCell<Option<(AnyWindowHandle, Entity<ClipboardXApp>)>>>;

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

    gpui_kit::application()
        .with_assets(CbxAssetSource)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            register_embedded_fonts(cx);

            let active_window: ActiveWindowSlot = Rc::new(RefCell::new(None));
            let hide_generation: Rc<Cell<u64>> = Rc::new(Cell::new(0));

            open_main_window(
                &active_window,
                &hide_generation,
                &runtime,
                InitialPanelAction::Normal,
                cx,
            );

            // App-lifetime zero-polling event pump: stays responsive even when the main GPUI
            // window is destroyed under AutoHide to release its swapchain and textures.
            let rx = runtime.ui_rx.clone();
            let rt_loop = Rc::clone(&runtime);
            let win_slot = Rc::clone(&active_window);
            let gen_slot = Rc::clone(&hide_generation);
            cx.spawn(async move |cx: &mut AsyncApp| {
                loop {
                    let rx_bg = rx.clone();
                    let next = cx
                        .background_executor()
                        .spawn(async move {
                            let first = rx_bg.recv().ok()?;
                            let mut batch = Vec::with_capacity(8);
                            let mut saw_snapshot = matches!(first, UiSignal::SnapshotUpdated);
                            batch.push(first);
                            while let Ok(more) = rx_bg.try_recv() {
                                if matches!(more, UiSignal::SnapshotUpdated) {
                                    if saw_snapshot {
                                        continue;
                                    }
                                    saw_snapshot = true;
                                }
                                batch.push(more);
                                if batch.len() >= 32 {
                                    break;
                                }
                            }
                            Some(batch)
                        })
                        .await;
                    let Some(signals) = next else {
                        break;
                    };
                    cx.update(|cx| {
                        for signal in signals {
                            dispatch_app_signal(signal, &win_slot, &gen_slot, &rt_loop, cx);
                        }
                    });
                }
            })
            .detach();
        });
}

fn schedule_window_destroyed_reclaim(
    active_window: &ActiveWindowSlot,
    hide_generation: &Rc<Cell<u64>>,
    runtime: &Rc<AppRuntime>,
    cx: &mut App,
) {
    *active_window.borrow_mut() = None;
    let next_gen = hide_generation.get().wrapping_add(1);
    hide_generation.set(next_gen);
    runtime.trim_idle_memory();

    let win_slot = Rc::clone(active_window);
    let gen_slot = Rc::clone(hide_generation);
    let rt = Rc::clone(runtime);
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor()
            .timer(POST_HIDE_SWAPCHAIN_RECLAIM_DELAY)
            .await;
        cx.update(|_| {
            if gen_slot.get() == next_gen && win_slot.borrow().is_none() {
                rt.trim_idle_memory();
            }
        });
        cx.background_executor()
            .timer(POST_HIDE_DEEP_RECLAIM_DELAY)
            .await;
        cx.update(|_| {
            if gen_slot.get() == next_gen && win_slot.borrow().is_none() {
                rt.trim_idle_memory();
            }
        });
    })
    .detach();
}

fn open_main_window(
    active_window: &ActiveWindowSlot,
    hide_generation: &Rc<Cell<u64>>,
    runtime: &Rc<AppRuntime>,
    initial_action: InitialPanelAction,
    cx: &mut App,
) {
    runtime.capture_external_foreground();

    let scale = UiScale::from_config(&runtime.snapshot().config);
    let bounds = Bounds::centered(None, size(scale.px(720.0), scale.px(500.0)), cx);

    let rt = Rc::clone(runtime);
    let win_slot_cb = Rc::clone(active_window);
    let gen_slot_cb = Rc::clone(hide_generation);
    let rt_cb = Rc::clone(runtime);
    let on_destroyed: Rc<dyn Fn(&mut App)> = Rc::new(move |cx: &mut App| {
        schedule_window_destroyed_reclaim(&win_slot_cb, &gen_slot_cb, &rt_cb, cx);
    });

    let opened = gpui_kit::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            window_background: WindowBackgroundAppearance::Transparent,
            is_movable: true,
            ..Default::default()
        },
        cx,
        |window, cx| cx.new(|cx| ClipboardXApp::new(rt, initial_action, on_destroyed, window, cx)),
    );

    if let Ok((handle, entity)) = opened {
        hide_generation.set(hide_generation.get().wrapping_add(1));
        *active_window.borrow_mut() = Some((handle, entity));
        cx.activate(true);
    }
}

fn dispatch_app_signal(
    signal: UiSignal,
    active_window: &ActiveWindowSlot,
    hide_generation: &Rc<Cell<u64>>,
    runtime: &Rc<AppRuntime>,
    cx: &mut App,
) {
    let mut pending = Some(signal);
    let existing = active_window.borrow().clone();
    if let Some((handle, entity)) = existing {
        let forwarded = handle.update(cx, |_, window, cx| {
            if let Some(sig) = pending.take() {
                entity.update(cx, |view, cx| {
                    view.handle_signal(sig, window, cx);
                });
            }
        });
        if forwarded.is_ok() {
            return;
        }
        // Window handle was closed externally; drop stale reference, reclaim idle memory,
        // and fall through so wakeup/hotkey signals recreate the window on the first press.
        schedule_window_destroyed_reclaim(active_window, hide_generation, runtime, cx);
    }

    let Some(signal) = pending else {
        return;
    };

    // Main window is destroyed in AutoHide standby: short-circuit background snapshot/image
    // signals with zero GPU allocations or redraws, and recreate the window only on user wakeup.
    match signal {
        UiSignal::SnapshotUpdated
        | UiSignal::DetailLoaded(_)
        | UiSignal::BlobBytesLoaded { .. }
        | UiSignal::QuickClearFinished(_)
        | UiSignal::OcrFinished(_) => {}
        UiSignal::Power => runtime.trim_idle_memory(),
        UiSignal::Wakeup
        | UiSignal::Hotkey(HotkeyEventKind::TogglePanelPressed)
        | UiSignal::Tray(
            TrayEvent::PrimaryClick | TrayEvent::Action(TrayMenuAction::TogglePanel),
        ) => {
            open_main_window(
                active_window,
                hide_generation,
                runtime,
                InitialPanelAction::Normal,
                cx,
            );
        }
        UiSignal::Hotkey(HotkeyEventKind::TogglePausePressed)
        | UiSignal::Tray(TrayEvent::Action(TrayMenuAction::TogglePauseMonitoring)) => {
            let _ = runtime.toggle_pause();
        }
        UiSignal::Tray(TrayEvent::Action(TrayMenuAction::OpenSettings)) => {
            open_main_window(
                active_window,
                hide_generation,
                runtime,
                InitialPanelAction::OpenSettings,
                cx,
            );
        }
        UiSignal::Tray(TrayEvent::OpenCustomMenu { .. }) => {
            open_main_window(
                active_window,
                hide_generation,
                runtime,
                InitialPanelAction::Normal,
                cx,
            );
        }
        UiSignal::Tray(TrayEvent::Action(TrayMenuAction::ClearHistoryKeepFavoritesAndAccounts)) => {
            open_main_window(
                active_window,
                hide_generation,
                runtime,
                InitialPanelAction::QuickClearConfirm,
                cx,
            );
        }
        UiSignal::Tray(TrayEvent::Action(TrayMenuAction::Quit)) => cx.quit(),
        UiSignal::Hotkey(
            HotkeyEventKind::TogglePanelReleased | HotkeyEventKind::ToggleCompactPressed,
        ) => {}
    }
}

fn init_logging() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();
}
