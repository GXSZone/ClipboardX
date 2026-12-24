//! Physical placement resolution for the standalone external context-menu popup window.

use std::cell::Cell;
use std::rc::Rc;

use cbx_domain::ScreenRect;
use cbx_platform_shared::global_window_chrome;
use gpui_kit::{App, Window};

use super::{
    EXTERNAL_CONTEXT_PANEL_GAP, HoverCardRect, PopupPlacementAnchor,
    compute_cascading_submenu_layout, compute_external_context_menu_origin,
};
use cbx_ui_core::platform_bridge::global_platform_bundle;

#[derive(Clone, Copy)]
pub(super) struct PopupPlacementMetrics {
    pub(super) vis_w_log: f32,
    pub(super) vis_h_log: f32,
    pub(super) sub_w_log: f32,
    pub(super) sub_h_log: f32,
    pub(super) sub_gap_log: f32,
    pub(super) shadow_margin: f32,
    pub(super) row_top_logical_y: f32,
    pub(super) use_fixed_dual_slot_canvas: bool,
    pub(super) main_rect_opt: Option<ScreenRect>,
    pub(super) work_area_opt: Option<ScreenRect>,
    pub(super) activate_popup: bool,
}

/// Computes physical placement for the popup at its live window scale and records hit rects.
pub(super) fn resolve_external_popup_placement(
    window: &mut Window,
    cx: &mut App,
    metrics: PopupPlacementMetrics,
    exact_card_writer: &Rc<Cell<Option<HoverCardRect>>>,
) -> Option<PopupPlacementAnchor> {
    let scale = window.scale_factor().max(0.5);
    let pw = (metrics.vis_w_log * scale).round() as i32;
    let ph = (metrics.vis_h_log * scale).round() as i32;
    let sw = (metrics.sub_w_log * scale).round() as i32;
    let sh = (metrics.sub_h_log * scale).round() as i32;
    let pm = (metrics.shadow_margin * scale).round() as i32;
    let pg = (EXTERNAL_CONTEXT_PANEL_GAP * scale).round() as i32;
    let psg = (metrics.sub_gap_log * scale).round() as i32;
    let pe = (8.0 * scale).round() as i32;

    if let (Some(m_rect), Some(w_area)) = (metrics.main_rect_opt, metrics.work_area_opt) {
        let r_top = m_rect.1 + (metrics.row_top_logical_y * scale).round() as i32;
        let (vx, vy, on_left) =
            compute_external_context_menu_origin(m_rect, r_top, pw, ph, w_area, pg, pe);
        let fixed_canvas = metrics.use_fixed_dual_slot_canvas.then(|| {
            compute_cascading_submenu_layout((vx, vy), (pw, ph), (sw, sh), w_area, psg, pe, on_left)
        });
        let (place_x, place_y, place_w, place_h) = if let Some(fc) = fixed_canvas {
            global_window_chrome()
                .set_transient_popup_hit_rects_phys(Some(fc.hit_rects(pw, ph, sw, sh, false)));
            exact_card_writer.set(Some(fc.hover_card_rect(pw, ph, false, on_left)));
            (fc.window_x, fc.window_y, fc.window_w, fc.window_h)
        } else {
            global_window_chrome()
                .set_transient_popup_hit_rects_phys(Some(((vx, vy, vx + pw, vy + ph), None)));
            exact_card_writer.set(Some(HoverCardRect::from_i32(
                vx,
                vy,
                vx + pw,
                vy + ph,
                on_left,
            )));
            (vx, vy, pw, ph)
        };
        cx.spawn(async move |_| {
            let _ = global_platform_bundle()
                .window_focus
                .place_transient_popup_exact(
                    place_x,
                    place_y,
                    place_w,
                    place_h,
                    pm,
                    metrics.activate_popup,
                    false,
                );
        })
        .detach();
        Some(PopupPlacementAnchor {
            main_origin_phys: (vx, vy),
            main_size_phys: (pw, ph),
            sub_size_phys: (sw, sh),
            scale,
            main_placed_on_left: on_left,
            work_area: w_area,
            activate_popup: metrics.activate_popup,
            fixed_canvas,
        })
    } else {
        None
    }
}
