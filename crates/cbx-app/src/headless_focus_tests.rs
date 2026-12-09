//! Headless GPUI regression tests for opt-in search input focus, hover-expanded capsule
//! auto-collapse resilience under passive OS focus, and slim-mode external context menu
//! row-anchor locking and dwell handover.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cbx_model::{PasteActionMode, SettingsTab};
use cbx_shell_fsm::SearchFocusTrigger;
use gpui_kit::{AppContext, Modifiers, Styled, TestAppContext, VisualTestContext, px, size};

use crate::headless_ui_tests::{
    IsolatedTestDir, acquire_headless_ui_test_lock, build_test_runtime, click_debug_selector,
    ingest_text, redraw_headless,
};
use crate::shell::AppWorkspaceView;

#[gpui_kit::test]
fn counterexample_headless_search_opt_in_focus_capsule_hover_collapse_and_slim_context_anchor_lock(
    cx: &mut TestAppContext,
) {
    let _serial_guard = acquire_headless_ui_test_lock();
    let dir = IsolatedTestDir::new("search_focus_and_slim_ctx_anchor");
    let Some(runtime) = build_test_runtime(&dir) else {
        return;
    };
    let prior_clip = runtime.platform.read_clipboard_snapshot().ok().flatten();
    runtime.update_config(|c| {
        c.is_compact_mode = true;
        c.paste_mode = PasteActionMode::CopyOnly;
        c.smooth_collapse_animation = false;
        c.capsule_collapse_delay_ms = 200;
    });

    ingest_text(&runtime, "row-zero-clip", "Notes", 1_700_000_001_000);
    ingest_text(&runtime, "row-one-clip", "Editor", 1_700_000_002_000);
    ingest_text(&runtime, "row-two-clip", "Browser", 1_700_000_003_000);

    cx.update(gpui_kit::init);
    let ws_slot: Rc<RefCell<Option<gpui_kit::Entity<AppWorkspaceView>>>> =
        Rc::new(RefCell::new(None));
    let ws_capture = Rc::clone(&ws_slot);
    let rt = Rc::clone(&runtime);
    let handle = cx.open_window(size(px(360.0), px(540.0)), move |window, cx| {
        let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt, window, cx));
        *ws_capture.borrow_mut() = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
    });
    let Some(workspace) = ws_slot.borrow_mut().take() else {
        return;
    };
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    redraw_headless(&mut vcx);
    let history = vcx.read(|cx| workspace.read(cx).test_history());

    // 1. Default open state must never auto-focus the search input.
    let focused_on_boot =
        vcx.update(|window, cx| history.read(cx).test_is_search_focused(window, cx));
    assert!(
        !focused_on_boot,
        "search input must not grab keyboard focus automatically on panel creation"
    );

    // 2. Explicit left-click on `topbar-search-box` focuses search; collapsing into mini-capsule
    //    immediately clears search focus so subsequent hover-expands have no residual blinking caret.
    click_debug_selector(&mut vcx, "topbar-search-box", Modifiers::none());
    redraw_headless(&mut vcx);
    let focused_after_click =
        vcx.update(|window, cx| history.read(cx).test_is_search_focused(window, cx));
    assert!(
        focused_after_click,
        "explicit pointer click on search bar must focus search input"
    );

    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| ws.enter_mini_capsule_idle(window, cx));
    });
    redraw_headless(&mut vcx);
    let focused_after_collapse =
        vcx.update(|window, cx| history.read(cx).test_is_search_focused(window, cx));
    assert!(
        !focused_after_collapse,
        "collapsing into mini-capsule must blur search input back to panel root"
    );

    // 3. Explicit shortcut trigger (`Ctrl/Cmd+F`) focuses search, and pressing `Esc` to clear a
    //    non-empty search query clears both the query text and the search input focus.
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.test_simulate_hover_expanded_with_passive_focus(cx);
        });
        history.update(cx, |h, cx| {
            h.focus_for_trigger(SearchFocusTrigger::ExplicitShortcut, window, cx);
        });
    });
    redraw_headless(&mut vcx);
    assert!(vcx.update(|window, cx| history.read(cx).test_is_search_focused(window, cx)));

    vcx.simulate_input("Editor");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    redraw_headless(&mut vcx);
    assert_eq!(
        vcx.read(|cx| history.read(cx).test_search_query_str().to_owned()),
        ""
    );
    assert!(
        !vcx.update(|window, cx| history.read(cx).test_is_search_focused(window, cx)),
        "clearing search via Escape must return focus to panel root"
    );

    // 4. Returning from Settings and closing an inline modal must also keep focus on panel root.
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.open_settings(Some(SettingsTab::GeneralPaste), window, cx);
            ws.exit_settings(window, cx);
            ws.test_simulate_hover_expanded_with_passive_focus(cx);
        });
    });
    redraw_headless(&mut vcx);
    let focused_after_settings =
        vcx.update(|window, cx| history.read(cx).test_is_search_focused(window, cx));
    assert!(
        !focused_after_settings,
        "exiting Settings must return focus to panel root rather than search input"
    );

    if let Some(top_id) = vcx.read(|cx| history.read(cx).test_first_clip_id()) {
        vcx.update(|window, cx| {
            history.update(cx, |h, cx| {
                h.test_open_tag_modal_for_clip(top_id, window, cx)
            });
        });
        redraw_headless(&mut vcx);
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        redraw_headless(&mut vcx);
        let focused_after_modal =
            vcx.update(|window, cx| history.read(cx).test_is_search_focused(window, cx));
        assert!(
            !focused_after_modal,
            "dismissing an inline modal must not push focus into search input"
        );
    }

    // 5. Capsule hover-expanded panel with passive OS focus (and unfocused search box) MUST still
    //    collapse back to the mini-capsule once the pointer leaves for `capsule_collapse_delay_ms`.
    let leave_t0 = Instant::now();
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.test_simulate_hover_expanded_with_passive_focus(cx);
            let _ = ws.tick_capsule_hover(leave_t0, Some(false), window, cx);
            assert!(!ws.test_is_closing_to_capsule_idle());
            let _ = ws.tick_capsule_hover(
                leave_t0 + Duration::from_millis(220),
                Some(false),
                window,
                cx,
            );
            assert!(
                ws.test_is_closing_to_capsule_idle(),
                "hover-expanded panel without explicit search focus must collapse on pointer leave"
            );
        });
    });

    // 6. Slim external context menu anchor locks row highlight until >= 200ms dwell switches row
    //    and emits the target row's hover preview request.
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.test_simulate_hover_expanded_with_passive_focus(cx);
        });
        history.update(cx, |h, cx| {
            h.apply_slim_mode(true, window, cx);
            h.set_external_context_anchor_row(Some(0), cx);
        });
    });
    redraw_headless(&mut vcx);
    assert_eq!(
        vcx.read(|cx| history.read(cx).test_external_context_anchor_row()),
        Some(0)
    );

    let switched_req = vcx
        .update(|_, cx| history.update(cx, |h, cx| h.apply_external_context_hover_switch(2, cx)));
    assert!(
        switched_req.is_some_and(|req| req.row_index == 2 && !req.immediate),
        "expected dwell handover to row 2 to produce non-immediate hover preview request"
    );
    assert_eq!(vcx.read(|cx| history.read(cx).test_active_index()), Some(2));
    assert_eq!(
        vcx.read(|cx| history.read(cx).test_external_context_anchor_row()),
        None
    );

    if let Some(prev) = prior_clip {
        let _ = runtime.platform.write_clipboard(&prev);
    }
    runtime.shutdown_gracefully();
    runtime.engine.shutdown();
}

#[gpui_kit::test]
fn counterexample_headless_fullscreen_screenshot_capsule_restore_and_in_flight_expand_abort(
    cx: &mut TestAppContext,
) {
    let _serial_guard = acquire_headless_ui_test_lock();
    let dir = IsolatedTestDir::new("fullscreen_screenshot_capsule_restore");
    let Some(runtime) = build_test_runtime(&dir) else {
        return;
    };
    let prior_clip = runtime.platform.read_clipboard_snapshot().ok().flatten();
    runtime.update_config(|c| {
        c.is_compact_mode = true;
        c.paste_mode = PasteActionMode::CopyOnly;
    });

    ingest_text(
        &runtime,
        "screenshot-test-clip",
        "WeChat",
        1_700_000_010_000,
    );

    cx.update(gpui_kit::init);
    let ws_slot: Rc<RefCell<Option<gpui_kit::Entity<AppWorkspaceView>>>> =
        Rc::new(RefCell::new(None));
    let ws_capture = Rc::clone(&ws_slot);
    let rt = Rc::clone(&runtime);
    let handle = cx.open_window(size(px(360.0), px(540.0)), move |window, cx| {
        let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt, window, cx));
        *ws_capture.borrow_mut() = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
    });
    let Some(workspace) = ws_slot.borrow_mut().take() else {
        return;
    };
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    redraw_headless(&mut vcx);

    // 1. Reproduces the exact same-frame async race where `restore_full_panel` queued an async
    //    `window_geom_task` from `MiniCapsuleIdle` followed immediately by `enter_mini_capsule_idle`:
    //    `enter_mini_capsule_idle` MUST cancel the in-flight expansion so the capsule never pops open
    //    into a slim panel on the next tick.
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.test_enter_capsule_stage_immediate(cx);
            ws.restore_full_panel(true, false, window, cx);
            ws.enter_mini_capsule_idle(window, cx);
        });
    });
    vcx.run_until_parked();
    redraw_headless(&mut vcx);
    assert!(
        vcx.read(|cx| workspace.read(cx).test_is_mini_capsule_idle()),
        "in-flight full-panel expansion must be aborted when capsule standby is requested immediately"
    );

    // 2. Verifies silent capsule restoration after a fullscreen / WeChat Alt+A screenshot overlay
    //    exits keeps the workspace parked in `MiniCapsuleIdle` without expanding or focusing search.
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.restore_full_panel(true, false, window, cx);
        });
    });
    vcx.run_until_parked();
    redraw_headless(&mut vcx);
    assert!(!vcx.read(|cx| workspace.read(cx).test_is_mini_capsule_idle()));

    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.test_prepare_silent_capsule_restore(None, window, cx);
        });
    });
    vcx.run_until_parked();
    redraw_headless(&mut vcx);
    assert!(
        vcx.read(|cx| workspace.read(cx).test_is_mini_capsule_idle()),
        "silent fullscreen/screenshot capsule restore must park directly in MiniCapsuleIdle"
    );

    let history = vcx.read(|cx| workspace.read(cx).test_history());
    assert!(
        !vcx.update(|window, cx| history.read(cx).test_is_search_focused(window, cx)),
        "silent capsule restore must never focus the search input"
    );

    if let Some(prev) = prior_clip {
        let _ = runtime.platform.write_clipboard(&prev);
    }
    runtime.shutdown_gracefully();
    runtime.engine.shutdown();
}

#[gpui_kit::test]
fn history_panel_new_does_not_resync_already_synced_component_theme(cx: &mut TestAppContext) {
    let _serial_guard = acquire_headless_ui_test_lock();
    let dir = IsolatedTestDir::new("history_no_resync_theme");
    let Some(runtime) = build_test_runtime(&dir) else {
        return;
    };
    let sentinel = gpui_kit::Hsla {
        h: 0.33,
        s: 0.77,
        l: 0.44,
        a: 0.91,
    };

    cx.update(gpui_kit::init);
    let caret_slot: Rc<RefCell<Option<gpui_kit::Hsla>>> = Rc::new(RefCell::new(None));
    let caret_capture = Rc::clone(&caret_slot);
    let rt = Rc::clone(&runtime);
    let _handle = cx.open_window(size(px(680.0), px(420.0)), move |window, cx| {
        gpui_kit::component::Theme::global_mut(cx).caret = sentinel;
        let view = cx.new(|cx| crate::history::HistoryPanel::new(rt, Rc::new(|_| {}), window, cx));
        *caret_capture.borrow_mut() = Some(gpui_kit::component::Theme::global(cx).caret);
        gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
    });

    assert_eq!(
        *caret_slot.borrow(),
        Some(sentinel),
        "HistoryPanel::new must rely on AppWorkspaceView's prior sync_component_theme instead of re-invoking ComponentTheme::change"
    );

    runtime.shutdown_gracefully();
    runtime.engine.shutdown();
}
