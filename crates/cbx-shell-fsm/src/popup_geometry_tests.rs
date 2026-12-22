use super::*;

#[test]
fn tray_menu_initial_visual_bounds_stay_above_taskbar_at_all_scales() {
    for work in [(0, 0, 1920, 1040), (-1920, -1080, 0, -40)] {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0, 4.0] {
            for ui_scale in [0.9_f32, 1.0, 1.25, 1.5] {
                let (menu_w, menu_h) = tray_menu_scaled_size(ui_scale);
                let phys_h = (menu_h * scale).round();
                let work_h = (work.3 - work.1) as f32;
                for y in work.3..=work.3 + 40 {
                    let rect = compute_initial_tray_menu_logical_rect_scaled(
                        work.2 - 16,
                        y,
                        Some(work),
                        scale,
                        52.0,
                        ui_scale,
                    );
                    assert!(
                        rect.is_some_and(|r| {
                            let vis_top = ((r.y + 52.0) * scale).round();
                            let fits_above_taskbar = if work_h >= phys_h {
                                vis_top + phys_h <= work.3 as f32
                            } else {
                                vis_top >= work.1 as f32 - 1.0
                            };
                            (r.width - (menu_w + 104.0)).abs() < 0.01
                                && (r.height - (menu_h + 104.0)).abs() < 0.01
                                && fits_above_taskbar
                        }),
                        "anchor={y}, scale={scale}, ui_scale={ui_scale}, rect={rect:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn counterexample_tray_menu_scales_monotonically_with_ui_scale_and_clamps_bounds() {
    let (w_min, h_min) = tray_menu_scaled_size(0.5);
    let (w_100, h_100) = tray_menu_scaled_size(1.0);
    let (w_125, h_125) = tray_menu_scaled_size(1.25);
    let (w_max, h_max) = tray_menu_scaled_size(2.5);
    assert_eq!((w_100, h_100), (TRAY_MENU_WIDTH, TRAY_MENU_HEIGHT));
    assert!(w_min < w_100 && w_100 < w_125 && w_125 < w_max);
    assert!(h_min < h_100 && h_100 < h_125 && h_125 < h_max);
    assert_eq!(tray_menu_scaled_size(f32::NAN), (w_100, h_100));
}

#[test]
fn follow_caret_uses_online_monitor_when_hint_is_missing_or_stale() {
    let screens = [(-2560, 0, 0, 1440), (0, 0, 1920, 1040)];
    for caret_area in screens {
        let cursor = screens[usize::from(caret_area == screens[0])];
        for caret_work_area in [None, Some((3000, 0, 4000, 800)), Some(caret_area)] {
            let x = caret_area.0 + 110;
            let placement = resolve_popup_physical_placement(
                TargetMonitorInput {
                    mode: WindowPopupPosition::FollowCaret,
                    follow_cursor_monitor: false,
                    cursor_pos: Some((cursor.0 + 100, 500)),
                    cursor_work_area: Some(cursor),
                    caret_rect: Some((x, 400, x + 1, 422)),
                    caret_work_area,
                    remembered_origin: None,
                    fallback_work_area: Some(cursor),
                    all_work_areas: &screens,
                },
                336.0,
                440.0,
                |work| if work == Some(screens[0]) { 2.0 } else { 1.0 },
            );
            assert_eq!(placement.target_work_area, Some(caret_area));
            assert_eq!(placement.visual_origin.map(|p| p.0), Some(x));
        }
    }
}

#[test]
fn external_monitor_unplug_reclamps_remembered_origin_onto_active_work_area() {
    let primary = (0, 0, 1920, 1040);
    let online_only_primary = [primary];

    assert_eq!(
        clamp_remembered_origin_to_online_monitors(
            (2600, 300),
            680,
            420,
            12,
            &online_only_primary,
            primary,
        ),
        ((1920 - 680) / 2, (1040 - 420) / 2)
    );
    assert_eq!(
        clamp_remembered_origin_to_online_monitors(
            (-1600, 220),
            680,
            420,
            12,
            &online_only_primary,
            primary,
        ),
        ((1920 - 680) / 2, (1040 - 420) / 2)
    );
    assert_eq!(
        clamp_remembered_origin_to_online_monitors((3840, -900), 680, 420, 12, &[], primary),
        ((1920 - 680) / 2, (1040 - 420) / 2)
    );

    let dual = [primary, (1920, 0, 3840, 1040)];
    assert_eq!(
        clamp_remembered_origin_to_online_monitors((2100, 200), 680, 420, 12, &dual, primary),
        (2100, 200)
    );
    assert_eq!(
        clamp_remembered_origin_to_online_monitors((3400, 200), 680, 420, 12, &dual, primary),
        (3840 - 680 - 12, 200)
    );
}

#[test]
fn popup_position_and_logical_rect_helpers_cover_all_placement_modes() {
    let work = Some((0, 0, 1920, 1040));
    let monitors = [(0, 0, 1920, 1040)];
    let edge = compute_popup_visual_origin(PopupPositionInput {
        mode: WindowPopupPosition::AutoEdge,
        follow_cursor_monitor: true,
        phys_w: 680,
        phys_h: 420,
        margin: 12,
        cursor_pos: Some((400, 300)),
        cursor_work_area: work,
        caret_rect: None,
        caret_work_area: None,
        remembered_origin: None,
        remembered_source_metrics: None,
        fallback_work_area: work,
        all_work_areas: &monitors,
    });
    assert_eq!(edge, Some((1920 - 680 - 12, (1040 - 420) / 2)));

    let center = compute_popup_visual_origin(PopupPositionInput {
        mode: WindowPopupPosition::ScreenCenter,
        follow_cursor_monitor: true,
        phys_w: 680,
        phys_h: 420,
        margin: 12,
        cursor_pos: Some((100, 900)),
        cursor_work_area: work,
        caret_rect: None,
        caret_work_area: None,
        remembered_origin: None,
        remembered_source_metrics: None,
        fallback_work_area: work,
        all_work_areas: &monitors,
    });
    assert_eq!(center, Some(((1920 - 680) / 2, (1040 - 420) / 2)));

    let caret_above = compute_popup_visual_origin(PopupPositionInput {
        mode: WindowPopupPosition::FollowCaret,
        follow_cursor_monitor: true,
        phys_w: 680,
        phys_h: 420,
        margin: 12,
        cursor_pos: Some((100, 100)),
        cursor_work_area: work,
        caret_rect: Some((420, 820, 422, 840)),
        caret_work_area: work,
        remembered_origin: None,
        remembered_source_metrics: None,
        fallback_work_area: work,
        all_work_areas: &monitors,
    });
    assert_eq!(caret_above, Some((420, 820 - 6 - 420)));

    let scale = estimate_display_scale_factor((0, 0, 2880, 1728), Some((1920.0, 1200.0)));
    assert!((scale - 1.5).abs() < 0.01);

    let popup_rect = compute_initial_popup_logical_rect(
        (680.0, 420.0),
        1.5,
        52.0,
        PopupPositionInput {
            mode: WindowPopupPosition::AutoEdge,
            follow_cursor_monitor: true,
            phys_w: 1020,
            phys_h: 630,
            margin: 18,
            cursor_pos: None,
            cursor_work_area: Some((0, 0, 2880, 1728)),
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: None,
            remembered_source_metrics: None,
            fallback_work_area: None,
            all_work_areas: &[(0, 0, 2880, 1728)],
        },
    );
    assert!(popup_rect.is_some());
    if let Some(r) = popup_rect {
        assert_eq!(r.width, 680.0 + 104.0);
        assert_eq!(r.height, 420.0 + 104.0);
    }

    let tray_rect =
        compute_initial_tray_menu_logical_rect(2600, 1700, Some((0, 0, 2880, 1728)), 1.5, 52.0);
    assert!(tray_rect.is_some());
    if let Some(tr) = tray_rect {
        assert_eq!(tr.width, TRAY_MENU_WIDTH + 104.0);
        assert_eq!(tr.height, TRAY_MENU_HEIGHT + 104.0);
    }

    let (hover_left, on_left) = compute_logical_hover_popup_rect(
        LogicalRect::new(600.0, 100.0, 432.0, 524.0),
        120.0,
        260.0,
        444.0,
        664.0,
        52.0,
    );
    assert!(on_left);
    assert_eq!(hover_left.width, 444.0);

    let (_, on_left_near_edge) = compute_logical_hover_popup_rect(
        LogicalRect::new(-40.0, 100.0, 432.0, 524.0),
        120.0,
        260.0,
        444.0,
        664.0,
        52.0,
    );
    assert!(!on_left_near_edge);
}

#[test]
fn drawer_expand_collapse_and_height_clamping_preserve_edges() {
    assert_eq!(
        clamp_height_to_work_area(900.0, Some((0, 0, 1366, 720)), 1.0),
        720.0 - DOCK_MARGIN_LOGICAL * 2.0
    );

    let work = Some((0, 0, 1920, 1040));
    let flush_right_pre = (1592, 200);
    let flush_right_exp = compute_drawer_expand_origin(flush_right_pre, 328, 680, 420, work, 12);
    assert_eq!(flush_right_exp, (1240, 200));

    let (rx, ry, rlx, rly) = compute_slim_collapse_target(
        flush_right_exp,
        Some(flush_right_exp),
        Some(flush_right_pre),
        work,
        (680, 328, 420, 12),
        1.0,
    );
    assert_eq!((rx, ry), flush_right_pre);
    assert_eq!((rlx, rly), (352.0, 0.0));
}

#[test]
fn counterexample_remember_last_on_200_dpi_screen_a_summoned_from_100_dpi_screen_b_never_squashes()
{
    // Monitor A (primary, 200% DPI): 3840x2080 physical pixels -> logical 1920x1040.
    let screen_a = (0, 0, 3840, 2080);
    // Monitor B (secondary right, 100% DPI): 1920x1040 physical pixels.
    let screen_b = (3840, 0, 5760, 1040);
    let all = [screen_a, screen_b];

    // Remembered position sits on Monitor A (`(400, 300)`), while the user presses `Win+V`
    // with the mouse cursor resting on Monitor B (`(4500, 500)`) and `follow_cursor_monitor`
    // turned off so `RememberLast` stays anchored on Monitor A at 200% DPI.
    let resolved = resolve_popup_physical_placement(
        TargetMonitorInput {
            mode: WindowPopupPosition::RememberLast,
            follow_cursor_monitor: false,
            cursor_pos: Some((4500, 500)),
            cursor_work_area: Some(screen_b),
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: Some((400, 300)),
            fallback_work_area: Some(screen_b),
            all_work_areas: &all,
        },
        336.0,
        440.0,
        |work| match work {
            Some(w) if w == screen_a => 2.0,
            Some(w) if w == screen_b => 1.0,
            _ => 1.0,
        },
    );

    assert_eq!(resolved.target_work_area, Some(screen_a));
    assert!((resolved.scale - 2.0).abs() < f32::EPSILON);
    assert_eq!(resolved.phys_w, 672);
    assert_eq!(resolved.phys_h, 880);
    assert_eq!(resolved.visual_origin, Some((400, 300)));

    // When `follow_cursor_monitor` is enabled, summoning from Monitor B relocates onto
    // Monitor B at 100% DPI while preserving the normalized relative placement from Monitor A.
    let centered_on_a = ((3840 - 672) / 2, (2080 - 880) / 2);
    let followed = resolve_popup_physical_placement(
        TargetMonitorInput {
            mode: WindowPopupPosition::RememberLast,
            follow_cursor_monitor: true,
            cursor_pos: Some((4500, 500)),
            cursor_work_area: Some(screen_b),
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: Some(centered_on_a),
            fallback_work_area: Some(screen_a),
            all_work_areas: &all,
        },
        336.0,
        440.0,
        |work| match work {
            Some(w) if w == screen_a => 2.0,
            Some(w) if w == screen_b => 1.0,
            _ => 1.0,
        },
    );
    assert_eq!(followed.target_work_area, Some(screen_b));
    assert!((followed.scale - 1.0).abs() < f32::EPSILON);
    assert_eq!(followed.phys_w, 336);
    assert_eq!(followed.phys_h, 440);
    assert_eq!(
        followed.visual_origin,
        Some((3840 + (1920 - 336) / 2, (1040 - 440) / 2))
    );

    // `ScreenCenter` honors `follow_cursor_monitor` in both true (cursor display) and false
    // (stationary current/primary display) configurations.
    let center_follow = resolve_popup_physical_placement(
        TargetMonitorInput {
            mode: WindowPopupPosition::ScreenCenter,
            follow_cursor_monitor: true,
            cursor_pos: Some((4500, 500)),
            cursor_work_area: Some(screen_b),
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: None,
            fallback_work_area: Some(screen_a),
            all_work_areas: &all,
        },
        336.0,
        440.0,
        |work| if work == Some(screen_a) { 2.0 } else { 1.0 },
    );
    assert_eq!(center_follow.target_work_area, Some(screen_b));
    assert_eq!(
        center_follow.visual_origin,
        Some((3840 + (1920 - 336) / 2, (1040 - 440) / 2))
    );

    let center_stationary = resolve_popup_physical_placement(
        TargetMonitorInput {
            mode: WindowPopupPosition::ScreenCenter,
            follow_cursor_monitor: false,
            cursor_pos: Some((4500, 500)),
            cursor_work_area: Some(screen_b),
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: None,
            fallback_work_area: Some(screen_a),
            all_work_areas: &all,
        },
        336.0,
        440.0,
        |work| if work == Some(screen_a) { 2.0 } else { 1.0 },
    );
    assert_eq!(center_stationary.target_work_area, Some(screen_a));
    assert_eq!(center_stationary.visual_origin, Some(centered_on_a));
}

#[test]
fn property_heterogeneous_multi_monitor_placement_always_matches_landed_monitor_dpi() {
    let screen_left_150 = (-2880, 0, 0, 1560); // 150% DPI
    let screen_mid_200 = (0, 0, 3840, 2080); // 200% DPI
    let screen_right_100 = (3840, 0, 5760, 1040); // 100% DPI
    let monitors = [screen_left_150, screen_mid_200, screen_right_100];

    let scale_lookup = |work: Option<(i32, i32, i32, i32)>| -> f32 {
        match work {
            Some(w) if w == screen_left_150 => 1.5,
            Some(w) if w == screen_mid_200 => 2.0,
            Some(w) if w == screen_right_100 => 1.0,
            _ => 1.0,
        }
    };

    let cursors = [(-1400, 600), (1200, 800), (4600, 500)];
    let remembered_pts = [
        None,
        Some((-2200, 200)),
        Some((600, 400)),
        Some((4200, 180)),
        Some((99999, 99999)), // Unplugged third display -> must re-converge cleanly!
    ];
    let carets = [
        None,
        Some((-1800, 300, -1798, 324)),
        Some((900, 500, 902, 532)),
        Some((4100, 260, 4102, 280)),
    ];

    for &mode in WindowPopupPosition::ALL {
        for follow_cursor_monitor in [false, true] {
            for &(cx, cy) in &cursors {
                let c_work = select_work_area_for_point(&monitors, cx, cy);
                for &rem in &remembered_pts {
                    for &caret in &carets {
                        let caret_work = caret
                            .and_then(|(l, t, _, _)| select_work_area_for_point(&monitors, l, t));
                        for &(want_w, want_h) in &[(336.0_f32, 440.0_f32), (700.0, 520.0)] {
                            let res = resolve_popup_physical_placement(
                                TargetMonitorInput {
                                    mode,
                                    follow_cursor_monitor,
                                    cursor_pos: Some((cx, cy)),
                                    cursor_work_area: c_work,
                                    caret_rect: caret,
                                    caret_work_area: caret_work,
                                    remembered_origin: rem,
                                    fallback_work_area: Some(screen_right_100),
                                    all_work_areas: &monitors,
                                },
                                want_w,
                                want_h,
                                scale_lookup,
                            );

                            let (ox, oy) = res.visual_origin.unwrap_or((0, 0));
                            let landed = select_work_area_for_point(
                                &monitors,
                                ox + res.phys_w / 2,
                                oy + res.phys_h / 2,
                            );
                            let expected_scale = scale_lookup(landed);
                            assert!(
                                (res.scale - expected_scale).abs() < 0.001,
                                "mode={mode:?} follow={follow_cursor_monitor} cursor=({cx},{cy}) rem={rem:?} caret={caret:?}: scale {} != landed monitor scale {}",
                                res.scale,
                                expected_scale
                            );
                            assert_eq!(res.phys_w, (res.logical_w * expected_scale).round() as i32);
                            assert_eq!(res.phys_h, (res.logical_h * expected_scale).round() as i32);
                            if let Some((ml, mt, mr, mb)) = landed {
                                assert!(ox >= ml && ox + res.phys_w <= mr);
                                assert!(oy >= mt && oy + res.phys_h <= mb);
                            }
                        }
                    }
                }
            }
        }
    }
}
