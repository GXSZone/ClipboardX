//! Pure window geometry, multi-monitor work-area clamping, drawer expand/collapse origin
//! calculations, DPI scale estimation, and native shadow region helpers.

use clipboardx_model::{AppConfig, WindowPopupPosition};
use clipboardx_platform::{configure_custom_shadow_window, flush_own_window_paint};
use gpui_kit::{AnyWindowHandle, AsyncApp, Bounds, WeakEntity, Window, point, px, size};
use std::time::Duration;

use crate::shell::focus_arbiter::clamp_remembered_origin_to_online_monitors;
use crate::shell::hover_preview_popup::{
    HOVER_CARD_GAP, HOVER_POPUP_CANVAS_HEIGHT, HOVER_POPUP_CANVAS_WIDTH,
};
use crate::shell::{AppWorkspaceView, DOCK_MARGIN_LOGICAL, window_shadow_margin};

/// Input parameters for resolving main panel invocation coordinates across monitor layouts.
pub(crate) struct PopupPositionInput<'a> {
    pub mode: WindowPopupPosition,
    pub phys_w: i32,
    pub phys_h: i32,
    pub margin: i32,
    pub cursor_pos: Option<(i32, i32)>,
    pub cursor_work_area: Option<(i32, i32, i32, i32)>,
    pub caret_rect: Option<(i32, i32, i32, i32)>,
    pub caret_work_area: Option<(i32, i32, i32, i32)>,
    pub remembered_origin: Option<(i32, i32)>,
    pub fallback_work_area: Option<(i32, i32, i32, i32)>,
    pub all_work_areas: &'a [(i32, i32, i32, i32)],
}

/// Computes target physical visual `(x, y)` origin for invoking the main panel according to
/// the user's `WindowPopupPosition` setting (`AutoEdge` / `FollowCursor` / `FollowCaret` /
/// `RememberLast`), always clamped strictly inside an active online monitor work area.
pub(crate) fn compute_popup_visual_origin(input: PopupPositionInput<'_>) -> Option<(i32, i32)> {
    let PopupPositionInput {
        mode,
        phys_w,
        phys_h,
        margin,
        cursor_pos,
        cursor_work_area,
        caret_rect,
        caret_work_area,
        remembered_origin,
        fallback_work_area,
        all_work_areas,
    } = input;
    let work = cursor_work_area
        .or(fallback_work_area)
        .or_else(|| all_work_areas.first().copied())?;
    let (wl, wt, wr, wb) = work;
    let min_x = wl + margin;
    let max_x = (wr - phys_w - margin).max(min_x);
    let min_y = wt + margin;
    let max_y = (wb - phys_h - margin).max(min_y);

    let follow_cursor_or_center = || {
        if let Some((cx, cy)) = cursor_pos {
            let offset = (margin.max(8) + 6).min(24);
            let x = (cx + offset).clamp(min_x, max_x);
            let y = (cy + offset).clamp(min_y, max_y);
            (x, y)
        } else {
            let x = (wl + (wr - wl - phys_w) / 2).clamp(min_x, max_x);
            let y = (wt + (wb - wt - phys_h) / 2).clamp(min_y, max_y);
            (x, y)
        }
    };

    match mode {
        WindowPopupPosition::AutoEdge => {
            let x = max_x;
            let y = (wt + (wb - wt - phys_h) / 2).clamp(min_y, max_y);
            Some((x, y))
        }
        WindowPopupPosition::FollowCursor => Some(follow_cursor_or_center()),
        WindowPopupPosition::FollowCaret => {
            if let Some((cl, ct, _cr, cb)) = caret_rect {
                let (cwl, cwt, cwr, cwb) = caret_work_area.unwrap_or(work);
                let cmin_x = cwl + margin;
                let cmax_x = (cwr - phys_w - margin).max(cmin_x);
                let cmin_y = cwt + margin;
                let cmax_y = (cwb - phys_h - margin).max(cmin_y);
                let gap = (margin / 2).clamp(6, 14);
                let x = cl.clamp(cmin_x, cmax_x);
                let y = if cb + gap + phys_h <= cwb - margin {
                    (cb + gap).clamp(cmin_y, cmax_y)
                } else if ct - gap - phys_h >= cwt + margin {
                    (ct - gap - phys_h).clamp(cmin_y, cmax_y)
                } else {
                    (cb + gap).clamp(cmin_y, cmax_y)
                };
                Some((x, y))
            } else {
                Some(follow_cursor_or_center())
            }
        }
        WindowPopupPosition::RememberLast => {
            if let Some(remembered) = remembered_origin {
                Some(clamp_remembered_origin_to_online_monitors(
                    remembered,
                    phys_w,
                    phys_h,
                    margin,
                    all_work_areas,
                    work,
                ))
            } else {
                let x = (wl + (wr - wl - phys_w) / 2).clamp(min_x, max_x);
                let y = (wt + (wb - wt - phys_h) / 2).clamp(min_y, max_y);
                Some((x, y))
            }
        }
    }
}

/// Estimates DPI scale factor by matching physical monitor work-area width against GPUI logical display width.
pub(super) fn estimate_display_scale_factor(
    work_area_phys: (i32, i32, i32, i32),
    logical_display_size: Option<(f32, f32)>,
) -> f32 {
    let Some((log_w, log_h)) = logical_display_size else {
        return 1.0;
    };
    if log_w <= 1.0 || log_h <= 1.0 {
        return 1.0;
    }
    let phys_w = (work_area_phys.2 - work_area_phys.0).max(1) as f32;
    let phys_h = (work_area_phys.3 - work_area_phys.1).max(1) as f32;
    let raw = (phys_w / log_w).max(phys_h / log_h);
    if raw.is_finite() {
        raw.clamp(1.0, 4.0)
    } else {
        1.0
    }
}

/// Pre-computes logical `Bounds<Pixels>` for opening the main floating panel directly at its
/// target popup origin (eliminating the first-frame centered white flash before `SetWindowPos`).
pub(super) fn compute_initial_popup_window_bounds(
    visual_size: (f32, f32),
    scale: f32,
    input: PopupPositionInput<'_>,
) -> Option<Bounds<gpui_kit::Pixels>> {
    let (visual_w, visual_h) = visual_size;
    let scale = if scale.is_finite() {
        scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let (px_x, px_y) = compute_popup_visual_origin(input)?;
    let pad = window_shadow_margin() * 2.0;
    let origin_x = px_x as f32 / scale - window_shadow_margin();
    let origin_y = px_y as f32 / scale - window_shadow_margin();
    Some(Bounds::new(
        point(px(origin_x), px(origin_y)),
        size(px(visual_w + pad), px(visual_h + pad)),
    ))
}

/// Gently clamps a desired logical panel height inside the active monitor's physical work area
/// so a tall remembered height never overflows when moving to a smaller secondary screen.
pub(super) fn clamp_height_to_work_area(
    desired_logical_h: f32,
    work_area_phys: Option<(i32, i32, i32, i32)>,
    scale: f32,
) -> f32 {
    let clamped = AppConfig::clamp_window_height(desired_logical_h);
    let Some((_, wt, _, wb)) = work_area_phys else {
        return clamped;
    };
    let s = if scale.is_finite() {
        scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let max_logical_h =
        ((wb - wt) as f32 / s - DOCK_MARGIN_LOGICAL * 2.0).max(AppConfig::WINDOW_HEIGHT_MIN);
    clamped.min(max_logical_h).round()
}

/// Computes the target physical visual `(x, y)` origin when expanding a slim panel (`cur_w`)
/// into a wider dual-pane / settings panel (`target_w`) inside `work_area`.
pub(super) fn compute_drawer_expand_origin(
    pre_origin: (i32, i32),
    cur_w: i32,
    target_w: i32,
    cur_h: i32,
    work_area: Option<(i32, i32, i32, i32)>,
    dock_margin: i32,
) -> (i32, i32) {
    let (pre_x, pre_y) = pre_origin;
    let Some((wl, wt, wr, wb)) = work_area else {
        return (pre_x, pre_y);
    };
    let margin = dock_margin.max(0);
    let eff_left_margin = (pre_x - wl).clamp(0, margin);
    let eff_right_margin = (wr - (pre_x + cur_w)).clamp(0, margin);
    let max_x = (wr - eff_right_margin - target_w).max(wl);
    let min_x = (wl + eff_left_margin).min(max_x);
    let target_x = pre_x.clamp(min_x, max_x);

    let target_y = if pre_y + cur_h <= wt + 24 || pre_y >= wb - 24 {
        let max_y = (wb - margin - cur_h).max(wt);
        let min_y = (wt + margin).min(max_y);
        pre_y.clamp(min_y, max_y)
    } else {
        pre_y
    };

    (target_x, target_y)
}

/// Computes the exact target origin `(target_x, target_y)` and local morph offset `(to_x, to_y)`
/// when collapsing a wider panel (`phys_dual_w`) down to a narrower panel (`phys_slim_w`).
pub(super) fn compute_slim_collapse_target(
    cur_origin: (i32, i32),
    settled_expand_origin: Option<(i32, i32)>,
    pre_expand_origin: Option<(i32, i32)>,
    work_area: Option<(i32, i32, i32, i32)>,
    panel_metrics: (i32, i32, i32, i32),
    scale: f32,
) -> (i32, i32, f32, f32) {
    let (phys_dual_w, phys_slim_w, _phys_h, phys_margin) = panel_metrics;
    let (cur_x, cur_y) = cur_origin;
    let unmoved = settled_expand_origin
        .is_some_and(|(sx, sy)| (cur_x - sx).abs() <= 4 && (cur_y - sy).abs() <= 4);
    let mut tx = match pre_expand_origin {
        Some((px_x, _)) if unmoved => px_x,
        _ => {
            let near_right = work_area
                .is_some_and(|(_, _, wr, _)| wr - (cur_x + phys_dual_w) <= phys_margin + 8);
            if near_right {
                cur_x + (phys_dual_w - phys_slim_w).max(0)
            } else {
                cur_x
            }
        }
    };

    if let Some((wl, _, wr, _)) = work_area {
        let margin = phys_margin.max(0);
        let eff_left_margin = (cur_x - wl).clamp(0, margin);
        let eff_right_margin = (wr - (cur_x + phys_dual_w)).clamp(0, margin);
        let max_x = (wr - eff_right_margin - phys_slim_w).max(wl);
        let min_x = (wl + eff_left_margin).min(max_x);
        tx = tx.clamp(min_x, max_x);
    }

    let max_span_x = (phys_dual_w - phys_slim_w).max(0);
    tx = tx.clamp(cur_x, cur_x + max_span_x);
    let ty = cur_y;

    let inv_scale = 1.0 / scale.max(0.5);
    let to_local_x = (tx - cur_x) as f32 * inv_scale;
    let to_local_y = 0.0;
    (tx, ty, to_local_x, to_local_y)
}

/// Confirms that `AppWorkspaceView::render` has advanced past `baseline_render` before revealing
/// an atomic freeze-curtain resize.
pub(super) async fn wait_for_render_advance(
    this: &WeakEntity<AppWorkspaceView>,
    win_handle: AnyWindowHandle,
    geom_token: u64,
    baseline_render: u64,
    trigger_flush: bool,
    cx: &mut AsyncApp,
) -> bool {
    if trigger_flush {
        flush_own_window_paint();
    }
    for attempt in 0..8 {
        let mut valid = false;
        let mut advanced = false;
        let _ = this.update(cx, |ws, _| {
            valid = ws.geom_gen == geom_token;
            advanced = ws.render_count != baseline_render;
        });
        if !valid {
            return false;
        }
        if advanced {
            return true;
        }
        let _ = win_handle.update(cx, |_, window, _| {
            window.refresh();
        });
        if attempt > 0 && trigger_flush {
            flush_own_window_paint();
        }
        cx.background_executor()
            .timer(Duration::from_millis(8))
            .await;
    }
    let mut valid = false;
    let _ = this.update(cx, |ws, _| {
        valid = ws.geom_gen == geom_token;
    });
    valid
}

pub(super) fn sync_native_shadow_region(window: &Window, visual_radius: f32) {
    let scale = window.scale_factor();
    configure_custom_shadow_window(
        (window_shadow_margin() * scale).round() as i32,
        (visual_radius * scale).round() as i32,
    );
}

pub(super) fn sync_native_shadow_region_scaled(scale: f32, visual_radius: f32) {
    configure_custom_shadow_window(
        (window_shadow_margin() * scale).round() as i32,
        (visual_radius * scale).round() as i32,
    );
}

pub(super) fn resize_visual_window(window: &mut Window, visual_w: f32, visual_h: f32) {
    let pad = window_shadow_margin() * 2.0;
    window.resize(size(px(visual_w + pad), px(visual_h + pad)));
}

/// Computes logical popup bounds beside the main window on sessions without physical screen rect APIs.
pub(super) fn compute_logical_popup_bounds(
    main_bounds: Bounds<gpui_kit::Pixels>,
    row_visual_center_y: f32,
    card_w: f32,
    total_w: f32,
    total_h: f32,
) -> (Bounds<gpui_kit::Pixels>, bool) {
    let main_vis_x = f32::from(main_bounds.origin.x) + window_shadow_margin();
    let main_vis_y = f32::from(main_bounds.origin.y) + window_shadow_margin();
    let main_vis_r =
        f32::from(main_bounds.origin.x + main_bounds.size.width) - window_shadow_margin();
    let fits_left = main_vis_x - HOVER_CARD_GAP - card_w >= 4.0;
    let (vis_x, on_left) = if fits_left {
        (main_vis_x - HOVER_CARD_GAP - HOVER_POPUP_CANVAS_WIDTH, true)
    } else {
        (main_vis_r + HOVER_CARD_GAP, false)
    };
    let anchor_y = main_vis_y + row_visual_center_y;
    let vis_y = (anchor_y - HOVER_POPUP_CANVAS_HEIGHT * 0.5).max(4.0);
    (
        Bounds::new(
            point(
                px(vis_x - window_shadow_margin()),
                px(vis_y - window_shadow_margin()),
            ),
            size(px(total_w), px(total_h)),
        ),
        on_left,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::popup_coordinator::compute_initial_tray_menu_bounds;

    #[test]
    fn popup_position_supports_auto_edge_follow_cursor_caret_and_remember_last() {
        let work = Some((0, 0, 1920, 1040));
        let monitors = [(0, 0, 1920, 1040)];
        let edge = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::AutoEdge,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((400, 300)),
            cursor_work_area: work,
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: None,
            fallback_work_area: work,
            all_work_areas: &monitors,
        });
        assert_eq!(edge, Some((1920 - 680 - 12, (1040 - 420) / 2)));

        let cur_mid = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::FollowCursor,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((300, 200)),
            cursor_work_area: work,
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: None,
            fallback_work_area: work,
            all_work_areas: &monitors,
        });
        assert_eq!(cur_mid, Some((318, 218)));
        let cur_corner = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::FollowCursor,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((1890, 1020)),
            cursor_work_area: work,
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: None,
            fallback_work_area: work,
            all_work_areas: &monitors,
        });
        assert_eq!(cur_corner, Some((1920 - 680 - 12, 1040 - 420 - 12)));

        let caret_below = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::FollowCaret,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((100, 100)),
            cursor_work_area: work,
            caret_rect: Some((420, 240, 422, 260)),
            caret_work_area: work,
            remembered_origin: None,
            fallback_work_area: work,
            all_work_areas: &monitors,
        });
        assert_eq!(caret_below, Some((420, 266)));

        let caret_above = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::FollowCaret,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((100, 100)),
            cursor_work_area: work,
            caret_rect: Some((420, 820, 422, 840)),
            caret_work_area: work,
            remembered_origin: None,
            fallback_work_area: work,
            all_work_areas: &monitors,
        });
        assert_eq!(caret_above, Some((420, 820 - 6 - 420)));

        let caret_fallback = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::FollowCaret,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((300, 200)),
            cursor_work_area: work,
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: None,
            fallback_work_area: work,
            all_work_areas: &monitors,
        });
        assert_eq!(caret_fallback, Some((318, 218)));

        let remembered = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::RememberLast,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((100, 100)),
            cursor_work_area: work,
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: Some((520, 260)),
            fallback_work_area: work,
            all_work_areas: &monitors,
        });
        assert_eq!(remembered, Some((520, 260)));

        let unplugged_fallback = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::RememberLast,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((100, 100)),
            cursor_work_area: work,
            caret_rect: None,
            caret_work_area: None,
            remembered_origin: Some((2600, 300)),
            fallback_work_area: work,
            all_work_areas: &monitors,
        });
        assert_eq!(
            unplugged_fallback,
            Some(((1920 - 680) / 2, (1040 - 420) / 2))
        );
    }

    #[test]
    fn partially_clamped_slim_to_dual_collapse_restores_exact_pre_expand_origin() {
        let work = Some((0, 0, 1920, 1040));
        let (tx, ty, lx, ly) = compute_slim_collapse_target(
            (1228, 280),
            Some((1228, 280)),
            Some((1400, 280)),
            work,
            (680, 328, 420, 12),
            1.0,
        );
        assert_eq!((tx, ty), (1400, 280));
        assert_eq!((lx, ly), (172.0, 0.0));
    }

    #[test]
    fn initial_popup_and_tray_bounds_land_directly_on_target_without_centered_flash() {
        let work = Some((0, 0, 2880, 1728));
        let scale = estimate_display_scale_factor((0, 0, 2880, 1728), Some((1920.0, 1200.0)));
        assert!((scale - 1.5).abs() < 0.01);

        let monitors = [(0, 0, 2880, 1728)];
        let b = compute_initial_popup_window_bounds(
            (680.0, 420.0),
            scale,
            PopupPositionInput {
                mode: WindowPopupPosition::AutoEdge,
                phys_w: (680.0 * scale).round() as i32,
                phys_h: (420.0 * scale).round() as i32,
                margin: (DOCK_MARGIN_LOGICAL * scale).round() as i32,
                cursor_pos: Some((1000, 800)),
                cursor_work_area: work,
                caret_rect: None,
                caret_work_area: None,
                remembered_origin: None,
                fallback_work_area: work,
                all_work_areas: &monitors,
            },
        );
        let Some(bounds) = b else {
            return;
        };
        let expected_vis_x = (2880 - (680.0 * 1.5) as i32 - (12.0 * 1.5) as i32) as f32 / 1.5;
        assert!(
            (f32::from(bounds.origin.x) - (expected_vis_x - window_shadow_margin())).abs() < 1.0
        );
        assert_eq!(
            f32::from(bounds.size.width),
            680.0 + window_shadow_margin() * 2.0
        );

        let tray = compute_initial_tray_menu_bounds(2600, 1700, work, scale);
        assert!(tray.is_some());
        if let Some(tb) = tray {
            assert!(f32::from(tb.origin.x) > 1000.0);
            assert!(f32::from(tb.origin.y) > 500.0);
        }
    }

    #[test]
    fn remembered_tall_height_clamps_gently_to_work_area_and_survives_slim_dual_toggle() {
        let h_1080 = clamp_height_to_work_area(680.0, Some((0, 0, 1920, 1040)), 1.0);
        assert_eq!(h_1080, 680.0);

        let h_small = clamp_height_to_work_area(900.0, Some((0, 0, 1366, 720)), 1.0);
        assert_eq!(h_small, 720.0 - DOCK_MARGIN_LOGICAL * 2.0);

        let (tx, ty, lx, ly) = compute_slim_collapse_target(
            (1228, 120),
            Some((1228, 120)),
            Some((1400, 120)),
            Some((0, 0, 1920, 1040)),
            (680, 328, 680, 12),
            1.0,
        );
        assert_eq!((tx, ty), (1400, 120));
        assert_eq!((lx, ly), (172.0, 0.0));
    }

    #[test]
    fn edge_docked_drawer_expand_and_collapse_preserve_exact_edges_without_bounce() {
        let work = Some((0, 0, 1920, 1040));

        let flush_right_pre = (1592, 200);
        let flush_right_exp =
            compute_drawer_expand_origin(flush_right_pre, 328, 680, 420, work, 12);
        assert_eq!(flush_right_exp, (1240, 200));
        assert_eq!(flush_right_exp.0 + 680, 1920);
        assert_eq!(flush_right_pre.0 - flush_right_exp.0 + 328, 680);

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

        let flush_tl_pre = (0, 0);
        let flush_tl_exp = compute_drawer_expand_origin(flush_tl_pre, 328, 680, 420, work, 12);
        assert_eq!(flush_tl_exp, (0, 0));

        let flush_bottom_pre = (400, 620);
        let flush_bottom_exp =
            compute_drawer_expand_origin(flush_bottom_pre, 328, 680, 420, work, 12);
        assert_eq!(flush_bottom_exp, (400, 620));

        let custom_pre = (1516, 180);
        let custom_exp = compute_drawer_expand_origin(custom_pre, 400, 820, 420, work, 12);
        assert_eq!(custom_exp, (1096, 180));
        assert_eq!(custom_exp.0 + 820, 1916);
        let (cx, cy, clx, cly) = compute_slim_collapse_target(
            custom_exp,
            Some(custom_exp),
            Some(custom_pre),
            work,
            (820, 400, 420, 12),
            1.0,
        );
        assert_eq!((cx, cy), custom_pre);
        assert_eq!((clx, cly), (420.0, 0.0));

        let overlap_bottom_pre = (1592, 650);
        let overlap_bottom_exp =
            compute_drawer_expand_origin(overlap_bottom_pre, 328, 680, 420, work, 12);
        assert_eq!(overlap_bottom_exp, (1240, 650));
        let (obx, oby, oblx, obly) = compute_slim_collapse_target(
            overlap_bottom_exp,
            Some(overlap_bottom_exp),
            Some(overlap_bottom_pre),
            work,
            (680, 328, 420, 12),
            1.0,
        );
        assert_eq!((obx, oby), overlap_bottom_pre);
        assert_eq!((oblx, obly), (352.0, 0.0));

        let neg_work = Some((-2880, 0, 0, 1560));
        let neg_pre = (-492, 300);
        let neg_exp = compute_drawer_expand_origin(neg_pre, 492, 1020, 630, neg_work, 18);
        assert_eq!(neg_exp, (-1020, 300));
        assert_eq!(neg_exp.0 + 1020, 0);
        let (nx, ny, nlx, nly) = compute_slim_collapse_target(
            neg_exp,
            Some(neg_exp),
            Some(neg_pre),
            neg_work,
            (1020, 492, 630, 18),
            1.5,
        );
        assert_eq!((nx, ny), neg_pre);
        assert!((nlx - 352.0).abs() < 0.01);
        assert_eq!(nly, 0.0);
    }
}
