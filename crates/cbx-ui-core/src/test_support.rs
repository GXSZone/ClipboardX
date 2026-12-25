//! Shared headless GPUI interaction helpers used by UI crate tests.

/// Serializes headless GPUI tests (shared locale, OS clipboard and `WindowInputArbiter`) and
/// resets transient input guards before each test begins.
pub fn acquire_headless_ui_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    cbx_ui_primitives::reset_window_input_arbiter();
    guard
}

use gpui_kit::{Modifiers, MouseButton, VisualTestContext};

/// Clicks the center of the rendered element identified by `selector`.
pub fn click_debug_selector(vcx: &mut VisualTestContext, selector: &'static str, mods: Modifiers) {
    let bounds = vcx.debug_bounds(selector);
    assert!(bounds.is_some(), "missing rendered bounds for `{selector}`");
    if let Some(b) = bounds {
        vcx.simulate_mouse_down(b.center(), MouseButton::Left, mods);
        vcx.simulate_mouse_up(b.center(), MouseButton::Left, mods);
        vcx.run_until_parked();
    }
}

/// Draws one headless frame and drains the GPUI task queue.
pub fn redraw_headless(vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
}
