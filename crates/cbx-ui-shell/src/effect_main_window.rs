//! Deferred main-window placement and show actions: the physical placement request, the
//! show-action vocabulary, and the generation-guarded `schedule_main_window_placement` executor.
//!
//! Moved verbatim from `shell/effect_executor.rs`; behavior is unchanged.

use std::cell::Cell;
use std::rc::Rc;

use cbx_platform_shared::NativeWindowHandle;
use gpui_kit::{App, AsyncApp};

use crate::capsule::CAPSULE_IDLE_WIDTH;
use cbx_ui_core::platform_bridge::{PlatformBundle, global_platform_bundle, static_capabilities};

use super::{bump_effect_gen, sync_native_shadow_region_scaled};

/// Physical main-window placement request carrying target monitor shadow metrics.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MainWindowPlacement {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) phys_w: i32,
    pub(crate) phys_h: i32,
    pub(crate) shadow_scale_and_radius: Option<(f32, f32)>,
    pub(crate) keep_topmost: bool,
    /// Stage minimum logical visual size restored immediately after applying the target bounds
    /// so full-panel windows never linger at the `38x38` capsule floor.
    pub(crate) restore_min_visual_size: Option<(f32, f32)>,
}

/// Evaluates which halves of a deferred main-window effect task remain current under decoupled
/// geometry (`bounds_gen`) and focus/z-order (`focus_gen`) generation tokens.
pub(crate) const fn evaluate_placement_task_steps(
    bounds_matches: bool,
    focus_matches: bool,
    has_placement: bool,
    has_action: bool,
) -> (bool, bool) {
    (has_placement && bounds_matches, has_action && focus_matches)
}

/// Returns `true` when the actual OS visual rect after showing the main window drifted from the
/// requested physical dimensions by more than `4px` (for example after a cold-start DPI or show
/// transition) and requires an immediate reconciliation `SetWindowPos`.
pub(crate) const fn needs_post_show_bounds_reconciliation(
    target_w: i32,
    target_h: i32,
    actual_rect: Option<(i32, i32, i32, i32)>,
) -> bool {
    match actual_rect {
        Some((l, t, r, b)) => {
            let actual_w = r.saturating_sub(l);
            let actual_h = b.saturating_sub(t);
            actual_w.abs_diff(target_w) > 4 || actual_h.abs_diff(target_h) > 4
        }
        None => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MainWindowShowAction {
    /// Raises and activates the window (`SetForegroundWindow` / `activateIgnoringOtherApps:`).
    /// When `replay_search_char` is set, that printable character captured by the passive overlay
    /// hook is replayed through native input once activation completes so the OS IME can compose
    /// the first search keystroke.
    Activate {
        keep_topmost: bool,
        replay_search_char: Option<char>,
    },
    /// Shows the panel for passive keyboard navigation without activating the app process.
    ShowPassiveKey { keep_topmost: bool },
    /// Shows and raises the window above external popups without stealing OS or key-window focus,
    /// committing the passive-overlay keyboard capture lease once the OS window is visible.
    ShowNoActivate {
        keep_topmost: bool,
        passive_epoch: cbx_platform_shared::PassiveOverlayEpoch,
        main_native_handle: Option<NativeWindowHandle>,
    },
    /// Updates topmost state without changing visibility or focus.
    TopmostOnly(bool),
}

/// Arms a generation-bound passive-overlay summon session when `arm` is `true`, or disarms any
/// active passive-overlay capture and returns `0` otherwise.
pub(crate) fn sync_passive_overlay_for_summon(
    platform: &PlatformBundle,
    arm: bool,
) -> cbx_platform_shared::PassiveOverlayEpoch {
    if arm {
        platform.input.arm_passive_overlay_summon()
    } else {
        platform.input.disarm_passive_overlay_capture();
        0
    }
}

/// Resolves the [`MainWindowShowAction`] for summoning the floating history panel in
/// [`cbx_shell_fsm::PanelFocusMode::PassiveOverlay`].
pub(crate) fn passive_panel_show_action(
    keep_topmost: bool,
    from_hover: bool,
    passive_epoch: cbx_platform_shared::PassiveOverlayEpoch,
    main_native_handle: Option<NativeWindowHandle>,
) -> MainWindowShowAction {
    if from_hover || static_capabilities().supports_passive_overlay_key_hook() {
        MainWindowShowAction::ShowNoActivate {
            keep_topmost,
            passive_epoch,
            main_native_handle,
        }
    } else {
        MainWindowShowAction::ShowPassiveKey { keep_topmost }
    }
}

/// Callback run on the UI thread once a scheduled placement task finished, whether it applied
/// or a newer request superseded it.
pub(crate) type PlacementSettled = Box<dyn FnOnce(&mut App)>;

/// Defers OS main-window visual bounds, foreground activation, or non-activating topmost changes
/// outside active GPUI `App` borrows using decoupled `bounds_gen` and `focus_gen` tokens so
/// focus/topmost updates (`placement == None`) can never cancel an in-flight cold-start placement.
pub(crate) fn schedule_main_window_placement(
    bounds_gen_cell: &Rc<Cell<u64>>,
    focus_gen_cell: &Rc<Cell<u64>>,
    placement: Option<MainWindowPlacement>,
    action: Option<MainWindowShowAction>,
    on_settled: Option<PlacementSettled>,
    cx: &mut App,
) {
    let bounds_guard = placement.map(|_| bump_effect_gen(bounds_gen_cell));
    let focus_guard = action.map(|_| bump_effect_gen(focus_gen_cell));
    cx.spawn(async move |cx| {
        apply_scheduled_placement(bounds_guard, focus_guard, placement, action, cx).await;
        if let Some(done) = on_settled {
            cx.update(done);
        }
    })
    .detach();
}

/// Runs one scheduled placement/show request unless a newer request superseded its tokens.
async fn apply_scheduled_placement(
    bounds_guard: Option<(Rc<Cell<u64>>, u64)>,
    focus_guard: Option<(Rc<Cell<u64>>, u64)>,
    placement: Option<MainWindowPlacement>,
    action: Option<MainWindowShowAction>,
    cx: &mut AsyncApp,
) {
    let bounds_matches = bounds_guard
        .as_ref()
        .is_some_and(|(cell, token)| cell.get() == *token);
    let focus_matches = focus_guard
        .as_ref()
        .is_some_and(|(cell, token)| cell.get() == *token);
    let (run_placement, run_action) = evaluate_placement_task_steps(
        bounds_matches,
        focus_matches,
        placement.is_some(),
        action.is_some(),
    );
    if !run_placement && !run_action {
        return;
    }
    let platform = global_platform_bundle();
    let mut applied_before_show = false;
    if run_placement && let Some(spec) = placement {
        platform
            .window_frame
            .set_main_window_min_visual_size(CAPSULE_IDLE_WIDTH, CAPSULE_IDLE_WIDTH);
        if let Some((target_scale, visual_radius)) = spec.shadow_scale_and_radius {
            sync_native_shadow_region_scaled(target_scale, visual_radius);
        }
        applied_before_show = platform.window_frame.apply_main_window_visual_bounds(
            spec.x,
            spec.y,
            spec.phys_w,
            spec.phys_h,
            Some(spec.keep_topmost),
        );
    }
    if run_action {
        match action {
            Some(MainWindowShowAction::Activate {
                keep_topmost,
                replay_search_char,
            }) => {
                platform
                    .window_frame
                    .bring_main_window_to_front(keep_topmost);
                cbx_host::perf_trace::mark("native_show_activate");
                if let Some(ch) = replay_search_char {
                    for _ in 0..4 {
                        if platform.input.replay_search_char(ch).is_some() {
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(8))
                            .await;
                    }
                }
            }
            Some(MainWindowShowAction::ShowPassiveKey { keep_topmost }) => {
                platform
                    .window_frame
                    .show_main_window_passive_key(keep_topmost);
                cbx_host::perf_trace::mark("native_show_passive_key");
            }
            Some(MainWindowShowAction::ShowNoActivate {
                keep_topmost,
                passive_epoch,
                main_native_handle,
            }) => {
                platform
                    .window_frame
                    .show_main_window_no_activate(keep_topmost);
                cbx_host::perf_trace::mark("native_show_no_activate");
                if passive_epoch != 0 {
                    platform
                        .input
                        .commit_passive_overlay_visible(passive_epoch, main_native_handle);
                }
            }
            Some(MainWindowShowAction::TopmostOnly(topmost)) => {
                platform.window_frame.set_main_window_topmost(topmost);
            }
            None => {}
        }
    }
    if run_placement
        && let Some(spec) = placement
        && bounds_guard
            .as_ref()
            .is_some_and(|(cell, token)| cell.get() == *token)
    {
        let actual_rect = platform.window_frame.main_window_visual_rect();
        if !applied_before_show
            || needs_post_show_bounds_reconciliation(spec.phys_w, spec.phys_h, actual_rect)
        {
            if let Some((target_scale, visual_radius)) = spec.shadow_scale_and_radius {
                sync_native_shadow_region_scaled(target_scale, visual_radius);
            }
            let _ = platform.window_frame.apply_main_window_visual_bounds(
                spec.x,
                spec.y,
                spec.phys_w,
                spec.phys_h,
                Some(spec.keep_topmost),
            );
        }
        if let Some((min_w, min_h)) = spec.restore_min_visual_size {
            platform
                .window_frame
                .set_main_window_min_visual_size(min_w, min_h);
        }
    }
}
