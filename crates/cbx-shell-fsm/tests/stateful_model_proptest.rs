//! Stateful property tests covering [`FocusStack`] invariants and multi-monitor popup clamping.

use std::collections::HashSet;

use cbx_domain::{FilterTab, WindowPopupPosition};
use cbx_shell_fsm::{
    EscResolution, FocusStack, FocusTarget, PopupPositionInput,
    clamp_remembered_origin_to_online_monitors, compute_popup_visual_origin,
};
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};

fn arb_filter_tab() -> impl Strategy<Value = FilterTab> {
    prop::sample::select(FilterTab::ALL_FULL.to_vec())
}

fn arb_focus_target() -> impl Strategy<Value = FocusTarget> {
    prop::sample::select(FocusTarget::ALL.to_vec())
}

fn assert_focus_stack_invariants(stack: &FocusStack) -> Result<(), TestCaseError> {
    prop_assert!(stack.depth() >= 1, "FocusStack must never become empty");
    let unique: HashSet<_> = stack.as_slice().iter().copied().collect();
    prop_assert_eq!(
        unique.len(),
        stack.depth(),
        "FocusStack must remain duplicate-free: {:?}",
        stack.as_slice()
    );
    Ok(())
}

#[derive(Debug, Clone)]
enum FocusOp {
    Push(FocusTarget),
    Remove(FocusTarget),
    ReplaceRoot(FocusTarget),
    ResetOpen(FilterTab, bool),
    Escape(bool),
}

fn arb_focus_op() -> impl Strategy<Value = FocusOp> {
    prop_oneof![
        arb_focus_target().prop_map(FocusOp::Push),
        arb_focus_target().prop_map(FocusOp::Remove),
        arb_focus_target().prop_map(FocusOp::ReplaceRoot),
        (arb_filter_tab(), any::<bool>())
            .prop_map(|(tab, unlocked)| FocusOp::ResetOpen(tab, unlocked)),
        any::<bool>().prop_map(FocusOp::Escape),
    ]
}

#[test]
fn proptest_focus_stack_maintains_non_empty_unique_layers_under_random_mutations() {
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 256,
        ..ProptestConfig::default()
    });
    let strategy = (
        arb_focus_target(),
        proptest::collection::vec(arb_focus_op(), 1..=100),
    );

    let outcome = runner.run(&strategy, |(initial_root, ops)| {
        let mut stack = FocusStack::new(initial_root);
        assert_focus_stack_invariants(&stack)?;

        for op in ops {
            match op {
                FocusOp::Push(t) => stack.push(t),
                FocusOp::Remove(t) => {
                    let _ = stack.remove(t);
                }
                FocusOp::ReplaceRoot(t) => stack.replace_root(t),
                FocusOp::ResetOpen(tab, unlocked) => {
                    let _ = stack.reset_for_panel_open(tab, unlocked);
                }
                FocusOp::Escape(has_query) => {
                    let _ = stack.handle_escape(has_query);
                }
            }
            assert_focus_stack_invariants(&stack)?;
        }

        let max_steps = stack.depth();
        let mut dismissed = false;
        for _ in 0..max_steps {
            if stack.handle_escape(false) == EscResolution::DismissPanel {
                dismissed = true;
                break;
            }
            assert_focus_stack_invariants(&stack)?;
        }
        prop_assert!(dismissed, "FocusStack failed to reach DismissPanel on Esc");
        Ok(())
    });
    assert!(outcome.is_ok(), "FocusStack property failed: {outcome:?}");
}

fn arb_monitor_rect(
    min_w: i32,
    max_w: i32,
    min_h: i32,
    max_h: i32,
) -> impl Strategy<Value = (i32, i32, i32, i32)> {
    (
        -6_000_i32..=6_000,
        -4_000_i32..=4_000,
        min_w..=max_w,
        min_h..=max_h,
    )
        .prop_map(|(x, y, w, h)| (x, y, x + w, y + h))
}

fn arb_popup_mode() -> impl Strategy<Value = WindowPopupPosition> {
    prop_oneof![
        Just(WindowPopupPosition::AutoEdge),
        Just(WindowPopupPosition::ScreenCenter),
        Just(WindowPopupPosition::FollowCursor),
        Just(WindowPopupPosition::FollowCaret),
        Just(WindowPopupPosition::RememberLast),
    ]
}

fn rect_fits_inside_monitor(
    origin: (i32, i32),
    phys_w: i32,
    phys_h: i32,
    monitor: (i32, i32, i32, i32),
) -> bool {
    let (ox, oy) = (i64::from(origin.0), i64::from(origin.1));
    let (pw, ph) = (i64::from(phys_w), i64::from(phys_h));
    let (ml, mt, mr, mb) = (
        i64::from(monitor.0),
        i64::from(monitor.1),
        i64::from(monitor.2),
        i64::from(monitor.3),
    );
    ox >= ml && ox + pw <= mr && oy >= mt && oy + ph <= mb
}

#[test]
fn proptest_multi_monitor_clamping_and_popup_origin_always_land_inside_online_work_area() {
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 300,
        ..ProptestConfig::default()
    });

    let strategy = (
        280_i32..=1_100,
        320_i32..=1_000,
        -8_i32..=48,
        arb_popup_mode(),
        (-9_000_i32..=9_000, -9_000_i32..=9_000),
        proptest::option::of((-9_000_i32..=9_000, -9_000_i32..=9_000)),
        proptest::option::of(arb_monitor_rect(2, 40, 12, 32)),
        arb_monitor_rect(1_150, 3_840, 1_040, 2_160),
        proptest::collection::vec(arb_monitor_rect(320, 3_840, 240, 2_160), 0..=4),
        proptest::option::of(arb_monitor_rect(640, 2_560, 480, 1_600)),
        0_usize..=5,
    );

    let outcome = runner.run(
        &strategy,
        |(
            phys_w,
            phys_h,
            margin,
            mode,
            remembered,
            cursor_pos,
            caret_rect,
            capable_monitor,
            extra_monitors,
            unplugged_ghost_monitor,
            insert_pos,
        )| {
            let mut online_monitors = extra_monitors;
            let idx = insert_pos.min(online_monitors.len());
            online_monitors.insert(idx, capable_monitor);

            let active_work = unplugged_ghost_monitor.unwrap_or(capable_monitor);

            let clamped = clamp_remembered_origin_to_online_monitors(
                remembered,
                phys_w,
                phys_h,
                margin,
                &online_monitors,
                active_work,
            );
            prop_assert!(
                online_monitors
                    .iter()
                    .any(|&m| rect_fits_inside_monitor(clamped, phys_w, phys_h, m)),
                "clamped origin {clamped:?} (size {phys_w}x{phys_h}) escaped online monitors {online_monitors:?}"
            );

            for follow_cursor_monitor in [false, true] {
                let popup_origin = compute_popup_visual_origin(PopupPositionInput {
                    mode,
                    follow_cursor_monitor,
                    phys_w,
                    phys_h,
                    margin,
                    cursor_pos,
                    cursor_work_area: unplugged_ghost_monitor,
                    caret_rect,
                    caret_work_area: unplugged_ghost_monitor,
                    remembered_origin: Some(remembered),
                    remembered_source_metrics: None,
                    fallback_work_area: Some(capable_monitor),
                    all_work_areas: &online_monitors,
                });
                prop_assert!(popup_origin.is_some());
                if let Some(origin) = popup_origin {
                    prop_assert!(
                        online_monitors
                            .iter()
                            .any(|&m| rect_fits_inside_monitor(origin, phys_w, phys_h, m)),
                        "popup origin {origin:?} (mode {mode:?}, follow={follow_cursor_monitor}, size {phys_w}x{phys_h}) escaped online monitors {online_monitors:?}"
                    );
                }
            }
            Ok(())
        },
    );
    assert!(
        outcome.is_ok(),
        "Multi-monitor geometry property failed: {outcome:?}"
    );
}
