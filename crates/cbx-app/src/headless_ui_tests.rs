//! Deterministic headless GPUI UI interaction and layout tests powered by `gpui-kit/test-support`.
//!
//! Runs in-memory across Windows, macOS, and Linux CI without requiring a live display server,
//! GPU swapchain, OS keyring, or global hotkey/tray hooks.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{
    CapturedClipboardEvent, ClipboardPayload, FilterTab, SettingsTab, TrayAction, VaultEntryDraft,
};
use gpui_kit::{
    AppContext, Bounds, Modifiers, MouseButton, Styled, TestAppContext, VisualTestContext,
    WindowBounds, WindowOptions, point, px, size,
};
use zeroize::Zeroizing;

use crate::runtime::AppRuntime;
use crate::shell::tray_menu::{TRAY_MENU_HEIGHT, TRAY_MENU_WIDTH, TrayMenuCommand, TrayMenuView};
use crate::shell::{AppWorkspaceView, window_shadow_margin};

static HEADLESS_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct IsolatedTestDir(PathBuf);

impl IsolatedTestDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = HEADLESS_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cbx_headless_ui_{prefix}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&path);
        Self(path)
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for IsolatedTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn build_test_runtime(dir: &IsolatedTestDir) -> Option<Rc<AppRuntime>> {
    let res = AppRuntime::new_for_headless_ui_test(dir.path());
    assert!(
        res.is_ok(),
        "failed to bootstrap isolated headless UI test runtime: {:?}",
        res.err()
    );
    res.ok()
}

fn ingest_text(rt: &AppRuntime, text: &str, app_name: &str, ts_ms: i64) {
    let event = CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: text.to_owned(),
        },
        source_app_name: Some(app_name.to_owned()),
        source_app_id: None,
        captured_at_ms: ts_ms,
    };
    let res = rt.engine.ingest_event(event);
    assert!(
        res.is_ok(),
        "ingest_event should succeed for test fixture: {res:?}"
    );
}

fn open_tray_menu_for_test(
    cx: &mut TestAppContext,
    runtime: Rc<AppRuntime>,
    received: Rc<RefCell<Vec<TrayMenuCommand>>>,
) -> Option<(VisualTestContext, gpui_kit::AnyWindowHandle)> {
    let pad = window_shadow_margin() * 2.0;
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(TRAY_MENU_WIDTH + pad), px(TRAY_MENU_HEIGHT + pad)),
        ))),
        ..Default::default()
    };
    let window = cx.update(|cx| {
        gpui_kit::init(cx);
        let opened = cx.open_window(opts, |window, cx| {
            let sink = Rc::clone(&received);
            let view = cx.new(|cx| {
                TrayMenuView::new(
                    runtime,
                    Rc::new(move |cmd| {
                        sink.borrow_mut().push(cmd);
                    }),
                    window,
                    cx,
                )
            });
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });
        assert!(opened.is_ok(), "open headless tray menu window failed");
        opened.ok()
    });
    assert!(window.is_some());
    let handle = window?;
    let any_handle: gpui_kit::AnyWindowHandle = handle.into();
    let mut vcx = VisualTestContext::from_window(any_handle, cx);
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    Some((vcx, any_handle))
}

#[gpui_kit::test]
fn tray_menu_headless_layout_click_actions_shadow_outside_and_escape(cx: &mut TestAppContext) {
    let dir = IsolatedTestDir::new("tray");
    let Some(runtime) = build_test_runtime(&dir) else {
        return;
    };
    let received: Rc<RefCell<Vec<TrayMenuCommand>>> = Rc::new(RefCell::new(Vec::new()));

    // 1. Verify layout bounds and clicking "Ignore next copy" dispatches command and closes window.
    let Some((mut vcx, handle)) =
        open_tray_menu_for_test(cx, Rc::clone(&runtime), Rc::clone(&received))
    else {
        return;
    };
    for selector in [
        "tray-menu-shadow-host",
        "tray-menu-card",
        "tray-item-show",
        "tray-item-pause",
        "tray-item-ignore-next",
        "tray-item-settings",
        "tray-item-quit",
    ] {
        let bounds = vcx.debug_bounds(selector);
        assert!(bounds.is_some(), "missing rendered bounds for `{selector}`");
        if let Some(b) = bounds {
            assert!(
                f32::from(b.size.width) > 0.0 && f32::from(b.size.height) > 0.0,
                "selector `{selector}` rendered with zero dimensions: {b:?}"
            );
        }
    }

    if let Some(ignore_bounds) = vcx.debug_bounds("tray-item-ignore-next") {
        vcx.simulate_mouse_down(ignore_bounds.center(), MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
    }
    assert_eq!(
        received.borrow().as_slice(),
        &[TrayMenuCommand::IgnoreNextCopy]
    );
    assert!(
        cx.update(|cx| handle.update(cx, |_, _, _| {}).is_err()),
        "tray menu window should close after triggering a menu item"
    );

    // 2. Verify clicking "Pause" dispatches `TogglePause`.
    received.borrow_mut().clear();
    let Some((mut vcx, _handle)) =
        open_tray_menu_for_test(cx, Rc::clone(&runtime), Rc::clone(&received))
    else {
        return;
    };
    if let Some(pause_bounds) = vcx.debug_bounds("tray-item-pause") {
        vcx.simulate_mouse_down(pause_bounds.center(), MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
    }
    assert_eq!(
        received.borrow().as_slice(),
        &[TrayMenuCommand::Platform(TrayAction::TogglePause)]
    );

    // 3. Verify clicking inside the card header does NOT dismiss, while pressing Escape DOES dismiss.
    let Some((mut vcx, handle)) =
        open_tray_menu_for_test(cx, Rc::clone(&runtime), Rc::clone(&received))
    else {
        return;
    };
    if let Some(card_bounds) = vcx.debug_bounds("tray-menu-card") {
        let header_pt = point(
            card_bounds.origin.x + px(16.0),
            card_bounds.origin.y + px(10.0),
        );
        vcx.simulate_mouse_down(header_pt, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
    }
    assert!(
        cx.update(|cx| handle.update(cx, |_, _, _| {}).is_ok()),
        "clicking inside card header must keep tray menu open"
    );

    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(
        cx.update(|cx| handle.update(cx, |_, _, _| {}).is_err()),
        "pressing Escape must close tray menu window"
    );

    // 4. On platforms with an outer transparent shadow margin (Windows), clicking the shadow edge
    //    outside the visible card must immediately dismiss the menu.
    if window_shadow_margin() >= 8.0 {
        let Some((mut vcx, handle)) =
            open_tray_menu_for_test(cx, Rc::clone(&runtime), Rc::clone(&received))
        else {
            return;
        };
        let outer_shadow_pt = point(px(4.0), px(4.0));
        vcx.simulate_mouse_down(outer_shadow_pt, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        assert!(
            cx.update(|cx| handle.update(cx, |_, _, _| {}).is_err()),
            "clicking transparent shadow host margin must dismiss tray menu immediately"
        );
    }

    runtime.shutdown_gracefully();
    runtime.engine.shutdown();
}

#[gpui_kit::test]
fn workspace_headless_renders_history_filters_search_and_settings(cx: &mut TestAppContext) {
    let dir = IsolatedTestDir::new("workspace");
    let Some(runtime) = build_test_runtime(&dir) else {
        return;
    };
    ingest_text(
        &runtime,
        "ClipboardX 无头 UI 测试文本",
        "Notes",
        1_700_000_001_000,
    );
    ingest_text(
        &runtime,
        "fn main() {\n    let count = 42;\n    println!(\"{count}\");\n}",
        "VSCode",
        1_700_000_002_000,
    );
    ingest_text(&runtime, "#3B82F6", "Figma", 1_700_000_003_000);

    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(820.0), px(540.0)),
        ))),
        ..Default::default()
    };

    let mut ws_entity = None;
    let handle = cx.update(|cx| {
        gpui_kit::init(cx);
        let rt = Rc::clone(&runtime);
        let opened = cx.open_window(opts, |window, cx| {
            let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt, window, cx));
            ws_entity = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });
        assert!(opened.is_ok(), "open headless workspace window failed");
        opened.ok()
    });
    assert!(
        handle.is_some() && ws_entity.is_some(),
        "workspace window and entity should be initialized"
    );
    let (Some(handle), Some(workspace)) = (handle, ws_entity) else {
        return;
    };

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();

    let history = vcx.read(|cx| workspace.read(cx).test_history());
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 3);

    // Filter by Code tab -> only code snippet remains.
    vcx.update(|window, cx| {
        history.update(cx, |h, cx| h.test_switch_filter_tab(FilterTab::Code, cx));
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| history.read(cx).test_active_tab()),
        FilterTab::Code
    );
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 1);

    // Filter by Color tab -> only hex color item remains.
    vcx.update(|window, cx| {
        history.update(cx, |h, cx| h.test_switch_filter_tab(FilterTab::Color, cx));
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 1);

    // Switch back to All and run search query -> matches Chinese text entry.
    vcx.update(|window, cx| {
        history.update(cx, |h, cx| {
            h.test_switch_filter_tab(FilterTab::All, cx);
            h.test_set_search_query("无头", cx);
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 1);

    // Open Settings and cycle through all 6 tabs, then exit back to History cleanly.
    for tab in [
        SettingsTab::General,
        SettingsTab::Appearance,
        SettingsTab::VaultPrivacy,
        SettingsTab::StorageBackup,
        SettingsTab::OcrPlugins,
        SettingsTab::AboutUpdates,
    ] {
        vcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.open_settings(Some(tab), window, cx));
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
        assert!(vcx.read(|cx| workspace.read(cx).is_on_settings()));
    }

    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| ws.exit_settings(window, cx));
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert!(!vcx.read(|cx| workspace.read(cx).is_on_settings()));

    runtime.shutdown_gracefully();
    runtime.engine.shutdown();
}

#[gpui_kit::test]
fn workspace_headless_vault_lock_screen_enforces_lock_and_unlocks(cx: &mut TestAppContext) {
    let dir = IsolatedTestDir::new("vault");
    let Some(runtime) = build_test_runtime(&dir) else {
        return;
    };
    let pass = Zeroizing::new("StrongVaultPass!2026".to_owned());

    let init_res = runtime
        .engine
        .init_vault_with_passphrase(pass.as_bytes(), false);
    assert!(
        init_res.is_ok(),
        "vault initialization failed: {init_res:?}"
    );

    let draft = VaultEntryDraft {
        title: "GitHub Production".to_owned(),
        username: "octocat".to_owned(),
        password: Zeroizing::new("s3cr3t-p@ss".to_owned()).to_string(),
        note: "release signing account".to_owned(),
        auto_submit: false,
    };
    let insert_res = runtime.engine.create_vault_entry(draft);
    assert!(insert_res.is_ok(), "vault insert failed: {insert_res:?}");
    let _ = runtime.engine.lock_vault();
    let _ = runtime.engine.cas_thumb_bytes();
    assert!(!runtime.render_snapshot().vault_unlocked);

    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(820.0), px(540.0)),
        ))),
        ..Default::default()
    };

    let mut ws_entity = None;
    let handle = cx.update(|cx| {
        gpui_kit::init(cx);
        let rt = Rc::clone(&runtime);
        let opened = cx.open_window(opts, |window, cx| {
            let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt, window, cx));
            ws_entity = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });
        assert!(opened.is_ok());
        opened.ok()
    });
    assert!(
        handle.is_some() && ws_entity.is_some(),
        "vault workspace window should initialize"
    );
    let (Some(handle), Some(workspace)) = (handle, ws_entity) else {
        return;
    };

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    let history = vcx.read(|cx| workspace.read(cx).test_history());

    // Switch to Accounts tab while locked: must show zero unlocked entries and no selected vault item.
    vcx.update(|window, cx| {
        history.update(cx, |h, cx| {
            h.test_switch_filter_tab(FilterTab::Accounts, cx)
        });
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert!(!runtime.render_snapshot().vault_unlocked);
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 0);
    assert!(!vcx.read(|cx| history.read(cx).test_selected_vault_is_some()));

    // Unlock with valid passphrase and refresh UI: password-free credential row appears safely.
    assert!(
        runtime
            .engine
            .unlock_vault_with_passphrase(pass.as_bytes(), false)
            .is_ok()
    );
    vcx.update(|window, cx| {
        history.update(cx, |h, cx| h.refresh_items(cx));
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert!(runtime.render_snapshot().vault_unlocked);
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 1);

    // Re-lock and refresh UI: immediately clears visible vault rows and selection.
    let _ = runtime.engine.lock_vault();
    let _ = runtime.engine.cas_thumb_bytes();
    vcx.update(|window, cx| {
        history.update(cx, |h, cx| h.refresh_items(cx));
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 0);
    assert!(!vcx.read(|cx| history.read(cx).test_selected_vault_is_some()));

    runtime.shutdown_gracefully();
    runtime.engine.shutdown();
}

#[gpui_kit::test]
fn workspace_headless_delete_and_undo_restores_history_item(cx: &mut TestAppContext) {
    let dir = IsolatedTestDir::new("undo");
    let Some(runtime) = build_test_runtime(&dir) else {
        return;
    };
    ingest_text(&runtime, "first-clip", "Editor", 1_700_000_010_000);
    ingest_text(&runtime, "second-clip", "Editor", 1_700_000_020_000);

    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(820.0), px(540.0)),
        ))),
        ..Default::default()
    };

    let mut ws_entity = None;
    let handle = cx.update(|cx| {
        gpui_kit::init(cx);
        let rt = Rc::clone(&runtime);
        let opened = cx.open_window(opts, |window, cx| {
            let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt, window, cx));
            ws_entity = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });
        assert!(opened.is_ok());
        opened.ok()
    });
    assert!(
        handle.is_some() && ws_entity.is_some(),
        "undo workspace window should initialize"
    );
    let (Some(handle), Some(workspace)) = (handle, ws_entity) else {
        return;
    };

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();

    let history = vcx.read(|cx| workspace.read(cx).test_history());
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 2);

    let target_id = vcx.read(|cx| history.read(cx).test_first_clip_id());
    assert!(target_id.is_some());
    if let Some(id) = target_id {
        vcx.update(|window, cx| {
            history.update(cx, |h, cx| h.test_delete_clip_with_undo(id, cx));
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 1);
    assert!(vcx.read(|cx| history.read(cx).test_has_undo_banner()));

    vcx.update(|window, cx| {
        history.update(cx, |h, cx| h.test_undo_last_delete(cx));
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert_eq!(vcx.read(|cx| history.read(cx).test_visible_row_count()), 2);

    runtime.shutdown_gracefully();
    runtime.engine.shutdown();
}
