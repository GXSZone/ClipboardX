//! Headless tests that drive a complete [`ShellController`] without background wakeup pumps:
//! each step calls `drain_and_reconcile` and parks the executor, so launch and summon sequences
//! replay deterministically.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use cbx_domain::WindowBlurBehavior;
use cbx_ipc::host::UiEvent;
use gpui_kit::TestAppContext;

use crate::{FloatingStage, ShellController};
use cbx_host::test_support::{IsolatedTestDir, build_test_runtime};
use cbx_ui_core::platform_bridge::effective_blur_behavior;
use cbx_ui_core::test_support::acquire_headless_ui_test_lock;

/// Advances virtual time in small steps, reconciling the controller after each one.
fn settle(ctrl: &Rc<RefCell<ShellController>>, cx: &mut TestAppContext, total_ms: u64) {
    let mut elapsed = 0;
    while elapsed < total_ms {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.update(|cx| ctrl.borrow_mut().drain_and_reconcile(cx));
        cx.run_until_parked();
        elapsed += 50;
    }
}

/// Stage of the main workspace view and whether the controller considers it hidden.
fn main_window_state(
    ctrl: &Rc<RefCell<ShellController>>,
    cx: &mut TestAppContext,
) -> Option<(FloatingStage, bool)> {
    cx.update(|cx| {
        let shell = ctrl.borrow();
        let hidden = shell.main_window_hidden;
        shell
            .active_window
            .as_ref()
            .map(|(_, view)| (view.read(cx).stage, hidden))
    })
}

/// After a minimized start parks the capsule, the very first CLI toggle must expand it into
/// the full panel. The window opens at panel size and the capsule bounds land one task later; a
/// frame rendered in between used to "heal" the capsule back to `FullPanel`, so the first toggle
/// dismissed a panel nobody could see. The native footprint only exists on a real desktop, so the
/// race itself is replayed by the Xvfb system script; this test pins the shell-level sequence and
/// that the in-flight capsule placement marker never outlives its placement task.
#[gpui_kit::test]
fn counterexample_first_cli_toggle_after_minimized_start_expands_parked_capsule(
    cx: &mut TestAppContext,
) {
    let _serial_guard = acquire_headless_ui_test_lock();
    let dir = IsolatedTestDir::new("shell_f1_first_toggle");
    let Some(runtime) = build_test_runtime(&dir) else {
        return;
    };
    runtime.config().update_config(|c| {
        c.portable.blur_behavior = WindowBlurBehavior::DockRightCapsule;
        c.portable.smooth_collapse_animation = false;
        // The host desktop's real foreground app must not hide the capsule mid-test.
        c.portable.hide_capsule_in_fullscreen = false;
    });
    if effective_blur_behavior(&runtime.config().snapshot_config())
        != WindowBlurBehavior::DockRightCapsule
    {
        return;
    }
    cx.update(gpui_kit::init);

    let ctrl = cx.update(|cx| ShellController::build(Rc::clone(&runtime), cx));
    cx.update(|cx| ShellController::open_initial_surface(&ctrl, true, None, cx));
    cx.run_until_parked();
    settle(&ctrl, cx, 1_500);
    let parked = main_window_state(&ctrl, cx);
    assert_eq!(
        parked.map(|(stage, _)| stage),
        Some(FloatingStage::MiniCapsuleIdle),
        "a minimized start must park the capsule"
    );
    let leaked_token = cx.update(|cx| {
        ctrl.borrow()
            .active_window
            .as_ref()
            .and_then(|(_, view)| view.read(cx).capsule_placement_token())
    });
    assert_eq!(
        leaked_token, None,
        "the capsule placement marker must clear once its placement task ran"
    );

    runtime.shell().notify_ui(UiEvent::TogglePanelFromCli);
    settle(&ctrl, cx, 1_000);
    assert_eq!(
        main_window_state(&ctrl, cx),
        Some((FloatingStage::FullPanel, false)),
        "the first CLI toggle must expand the parked capsule into the visible full panel"
    );
}
