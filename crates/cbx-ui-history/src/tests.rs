use super::*;

#[test]
fn hover_state_stays_pinned_on_last_hovered_row_when_pointer_leaves() {
    let (active, ptr) = (None, None);
    let (active, ptr) = next_hover_state(active, ptr, 2, true);
    assert_eq!((active, ptr), (Some(2), Some(2)));
    let (active, ptr) = next_hover_state(active, ptr, 2, false);
    assert_eq!((active, ptr), (Some(2), None));
    let (active, ptr) = next_hover_state(active, ptr, 4, true);
    assert_eq!((active, ptr), (Some(4), Some(4)));
    let (active, ptr) = next_hover_state(active, ptr, 2, false);
    assert_eq!((active, ptr), (Some(4), Some(4)));
    let (active, ptr) = next_hover_state(active, ptr, 4, false);
    assert_eq!((active, ptr), (Some(4), None));
}

#[test]
fn fluid_drawer_layout_matches_exact_slim_and_dual_endpoints_without_overflow() {
    let left_list_w = 280.0;
    let slim_w = 300.0;
    let dual_w = 732.0;

    let at_slim = compute_drawer_layout(
        DrawerTransitionVisual {
            open: 0.0,
            current_w: slim_w,
            slim_w,
            dual_w,
        },
        left_list_w,
        1.0,
    );
    assert!(!at_slim.show_right_drawer);
    assert_eq!(at_slim.pad_top, 9.0);
    assert_eq!(at_slim.pad_bottom, 9.0);
    assert_eq!(at_slim.body_px, 10.0);
    assert_eq!(at_slim.outer_gap, 6.0);
    assert_eq!(at_slim.body_gap, 0.0);
    assert_eq!(at_slim.left_w, 280.0);
    assert_eq!(at_slim.right_viewport_w, 0.0);
    assert_eq!(at_slim.extra_chrome_opacity, 0.0);

    let mid_w = 516.0;
    let at_mid = compute_drawer_layout(
        DrawerTransitionVisual {
            open: 0.5,
            current_w: mid_w,
            slim_w,
            dual_w,
        },
        left_list_w,
        1.0,
    );
    assert!(at_mid.show_right_drawer);
    assert_eq!(at_mid.left_w, 280.0);
    assert!(at_mid.right_opacity > 0.0 && at_mid.right_opacity < 1.0);
    let used = at_mid.body_px * 2.0 + at_mid.left_w + at_mid.body_gap + at_mid.right_viewport_w;
    assert!((used - mid_w).abs() < 0.01);

    let at_dual = compute_drawer_layout(
        DrawerTransitionVisual {
            open: 1.0,
            current_w: dual_w,
            slim_w,
            dual_w,
        },
        left_list_w,
        1.0,
    );
    assert!(at_dual.show_right_drawer);
    assert_eq!(at_dual.pad_top, 10.0);
    assert_eq!(at_dual.pad_bottom, 9.0);
    assert_eq!(at_dual.body_px, 10.0);
    assert_eq!(at_dual.outer_gap, 7.0);
    assert_eq!(at_dual.body_gap, 10.0);
    assert_eq!(at_dual.left_w, left_list_w);
    assert_eq!(at_dual.target_right_w, 422.0);
    assert_eq!(at_dual.right_viewport_w, at_dual.target_right_w);
    assert_eq!(at_dual.right_opacity, 1.0);
    assert_eq!(at_dual.right_slide_x, 0.0);
    assert_eq!(at_dual.extra_chrome_opacity, 1.0);
}

#[test]
fn property_drawer_transition_locks_left_column_width_and_zero_slide_across_full_progress() {
    let slim_w = cbx_domain::LayoutSpec::WINDOW_SLIM_WIDTH;
    let dual_w = cbx_domain::LayoutSpec::WINDOW_DUAL_WIDTH;
    let left_w = cbx_domain::LayoutSpec::LEFT_LIST_WIDTH;
    for step in 0..=40 {
        let open = step as f32 / 40.0;
        let cur_w = slim_w + (dual_w - slim_w) * open;
        let layout = compute_drawer_layout(
            DrawerTransitionVisual {
                open,
                current_w: cur_w,
                slim_w,
                dual_w,
            },
            left_w,
            1.0,
        );
        assert!(
            (layout.left_w - left_w).abs() < 1e-4,
            "left column width drifted at open={open}: {}",
            layout.left_w
        );
        assert_eq!(layout.right_slide_x, 0.0);
        assert_eq!(layout.target_right_w, 422.0);
    }
}

#[test]
fn native_drag_flight_guard_blocks_reentrant_drag_and_releases_on_drop() {
    let flag = Arc::new(AtomicBool::new(false));
    let first = NativeDragFlightGuard::try_acquire(&flag);
    assert!(first.is_some());
    assert!(flag.load(Ordering::Acquire));
    assert!(NativeDragFlightGuard::try_acquire(&flag).is_none());
    drop(first);
    assert!(!flag.load(Ordering::Acquire));
    assert!(NativeDragFlightGuard::try_acquire(&flag).is_some());
}
