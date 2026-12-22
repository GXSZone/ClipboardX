use cbx_shell_fsm::{
    CapsulePlacement, DockEdge, ScreenRect, compute_capsule_collapse_plan,
    compute_panel_bounds_from_capsule, migrate_capsule_placement_to_monitor,
};

use super::{is_point_in_physical_rect, pre_resize_capsule_handoff_state};
use crate::shell::FloatingStage;
use crate::shell::capsule::compute_capsule_morph_blend;

#[test]
fn free_mid_screen_capsule_expand_and_collapse_preserve_exact_pixel_continuity() {
    let work = ScreenRect::from_tuple((0, 0, 1920, 1040));
    let cap_rect = ScreenRect::from_tuple((1820, 60, 1858, 118));
    let placement = CapsulePlacement::Free {
        vis_x: 1820,
        vis_y: 60,
    };
    let (px_x, px_y, offset) =
        compute_panel_bounds_from_capsule(cap_rect, work, placement, None, 700, 440, 12);
    assert_eq!((px_x, px_y), (1208, 12));
    assert_eq!(offset, Some((612, 48)));
    assert_eq!(px_x + 612, cap_rect.left);
    assert_eq!(px_y + 48, cap_rect.top);

    let plan = compute_capsule_collapse_plan(
        ScreenRect::from_tuple((1208, 12, 1908, 452)),
        work,
        placement,
        0,
        16,
        1.0,
    );
    assert_eq!((plan.cap_x, plan.cap_y), (1820, 60));
    assert_eq!((plan.to_local_x, plan.to_local_y), (612.0, 48.0));
    assert!(plan.glide_window.is_none());
}

#[test]
fn counterexample_shrink_to_capsule_never_flashes_full_window_stretched_capsule_before_os_resize() {
    // Regression counterexample: on macOS (`atomic_window_transition = false`), finishing the
    // collapse morph on an oversized `796x540` window must keep the shell locked to the
    // `(758, 241, 38, 58)` local capsule rect with full liquid-glass blend `(0.0, 1.0)` during
    // the current `on_next_frame -> render` pass instead of flipping to `MiniCapsuleIdle` with
    // `locked_shell_rect = None` (which stretched the capsule across `.size_full()` for 1 frame).
    let target_local = (758.0, 241.0, 38.0, 58.0);
    let handoff = pre_resize_capsule_handoff_state(target_local);
    assert_eq!(handoff.stage, FloatingStage::FullPanel);
    assert_eq!(handoff.locked_shell_rect, Some(target_local));
    assert!(handoff.hide_content);
    assert_eq!(
        compute_capsule_morph_blend(
            handoff.stage == FloatingStage::MiniCapsuleIdle,
            None,
            None,
            handoff.hide_content,
        ),
        (0.0, 1.0)
    );
}

#[test]
fn prop_capsule_shrink_handoff_locks_capsule_box_and_cursor_hit_bounds() {
    let mut seed: u64 = 0xCA95_01E5_2026_1213;
    let mut next_u64 = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        seed
    };

    for _ in 0..300 {
        let lx = ((next_u64() % 1200) as f32) - 50.0;
        let ly = ((next_u64() % 900) as f32) - 50.0;
        let lw = if next_u64() & 1 == 0 { 38.0 } else { 58.0 };
        let lh = if lw == 38.0 { 58.0 } else { 38.0 };
        let handoff = pre_resize_capsule_handoff_state((lx, ly, lw, lh));
        assert_eq!(handoff.stage, FloatingStage::FullPanel);
        assert_eq!(handoff.locked_shell_rect, Some((lx, ly, lw, lh)));
        assert!(handoff.hide_content);
        assert_eq!(
            compute_capsule_morph_blend(false, None, None, handoff.hide_content),
            (0.0, 1.0)
        );

        let ox = ((next_u64() % 4000) as i32) - 1000;
        let oy = ((next_u64() % 3000) as i32) - 1000;
        let pw = ((next_u64() % 120) as i32).max(1);
        let ph = ((next_u64() % 120) as i32).max(1);
        assert!(is_point_in_physical_rect(
            Some((ox, oy)),
            Some((ox, oy)),
            pw,
            ph
        ));
        assert!(is_point_in_physical_rect(
            Some((ox + pw, oy + ph)),
            Some((ox, oy)),
            pw,
            ph
        ));
        assert!(!is_point_in_physical_rect(
            Some((ox - 1, oy)),
            Some((ox, oy)),
            pw,
            ph
        ));
        assert!(!is_point_in_physical_rect(
            Some((ox + pw + 1, oy + ph)),
            Some((ox, oy)),
            pw,
            ph
        ));
    }
    assert!(!is_point_in_physical_rect(None, Some((0, 0)), 38, 58));
    assert!(!is_point_in_physical_rect(Some((10, 10)), None, 38, 58));
    assert!(!is_point_in_physical_rect(
        Some((10, 10)),
        Some((0, 0)),
        0,
        58
    ));
    assert!(!is_point_in_physical_rect(
        Some((i32::MAX, i32::MAX)),
        Some((i32::MAX - 10, i32::MAX - 10)),
        -5,
        58
    ));
}

#[test]
fn cross_monitor_capsule_hotkey_summon_relocates_to_cursor_display_and_collapses_in_place() {
    let screen_a = ScreenRect::from_tuple((0, 0, 1920, 1080));
    let screen_b = ScreenRect::from_tuple((1920, -540, 3840, 540));
    let docked_on_a = CapsulePlacement::Docked {
        edge: DockEdge::Right,
        anchor_center: Some(540),
    };

    // Hotkey summon on Monitor B migrates the right-docked capsule onto Monitor B, expands
    // the panel along Monitor B's right edge, and collapses back in-place on Monitor B.
    let (cap_on_b, place_on_b) =
        migrate_capsule_placement_to_monitor(docked_on_a, Some(screen_a), screen_b, 10, 1.0);
    let (px_x, px_y, _) =
        compute_panel_bounds_from_capsule(cap_on_b, screen_b, place_on_b, None, 336, 440, 12);
    assert_eq!(px_x, 3840 - 336 - 12);
    assert_eq!(px_y, -220);

    let collapse_on_b = compute_capsule_collapse_plan(
        ScreenRect::new(px_x, px_y, px_x + 336, px_y + 440),
        screen_b,
        place_on_b,
        10,
        16,
        1.0,
    );
    assert_eq!(collapse_on_b.cap_x, 3840 - 38 - 10);
    assert_eq!(collapse_on_b.cap_y, -29);
    assert!(
        collapse_on_b.glide_window.is_none(),
        "collapsing after cross-monitor summon must fold in-place on Monitor B without gliding back toward Monitor A"
    );
}
