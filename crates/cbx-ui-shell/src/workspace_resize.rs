//! Borderless eight-edge resize handle construction for [`AppWorkspaceView`].
//!
//! Moved verbatim from `shell/workspace_view.rs`; behavior is unchanged.

use std::sync::atomic::Ordering;

use cbx_domain::WindowResizeEdge;
use cbx_platform_shared::ResizeHandleLayout;
use cbx_ui_primitives::reset_blind_drag_click_guard;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, CursorStyle, Div, MouseButton, ResizeEdge, Stateful, div, px};

use crate::{AppWorkspaceView, USER_RESIZE_ARMED};
use cbx_ui_core::platform_bridge::start_borderless_window_resize;

pub(super) fn window_resize_handles(
    layout: ResizeHandleLayout,
    cx: &mut Context<'_, AppWorkspaceView>,
) -> Vec<AnyElement> {
    let inset = layout.handle_inset;
    let edge_t = layout.edge_thickness;
    let corner = layout.corner_span;
    let clear = layout.edge_clear;
    let alpha_hit = layout.needs_alpha_hit_surface;
    use CursorStyle as Cs;
    use ResizeEdge as Re;
    use WindowResizeEdge as We;

    vec![
        resize_handle(
            "resize-n",
            We::Top,
            Re::Top,
            Cs::ResizeUpDown,
            alpha_hit,
            cx,
            |d| {
                d.top(px(inset))
                    .left(px(clear))
                    .right(px(clear))
                    .h(px(edge_t))
            },
        ),
        resize_handle(
            "resize-s",
            We::Bottom,
            Re::Bottom,
            Cs::ResizeUpDown,
            alpha_hit,
            cx,
            |d| {
                d.bottom(px(inset))
                    .left(px(clear))
                    .right(px(clear))
                    .h(px(edge_t))
            },
        ),
        resize_handle(
            "resize-w",
            We::Left,
            Re::Left,
            Cs::ResizeLeftRight,
            alpha_hit,
            cx,
            |d| {
                d.left(px(inset))
                    .top(px(clear))
                    .bottom(px(clear))
                    .w(px(edge_t))
            },
        ),
        resize_handle(
            "resize-e",
            We::Right,
            Re::Right,
            Cs::ResizeLeftRight,
            alpha_hit,
            cx,
            |d| {
                d.right(px(inset))
                    .top(px(clear))
                    .bottom(px(clear))
                    .w(px(edge_t))
            },
        ),
        resize_handle(
            "resize-nw",
            We::TopLeft,
            Re::TopLeft,
            Cs::ResizeUpLeftDownRight,
            alpha_hit,
            cx,
            |d| d.top(px(inset)).left(px(inset)).size(px(corner)),
        ),
        resize_handle(
            "resize-ne",
            We::TopRight,
            Re::TopRight,
            Cs::ResizeUpRightDownLeft,
            alpha_hit,
            cx,
            |d| d.top(px(inset)).right(px(inset)).size(px(corner)),
        ),
        resize_handle(
            "resize-sw",
            We::BottomLeft,
            Re::BottomLeft,
            Cs::ResizeUpRightDownLeft,
            alpha_hit,
            cx,
            |d| d.bottom(px(inset)).left(px(inset)).size(px(corner)),
        ),
        resize_handle(
            "resize-se",
            We::BottomRight,
            Re::BottomRight,
            Cs::ResizeUpLeftDownRight,
            alpha_hit,
            cx,
            |d| d.bottom(px(inset)).right(px(inset)).size(px(corner)),
        ),
    ]
}

pub(super) fn resize_handle(
    id: &'static str,
    native_edge: WindowResizeEdge,
    gpui_edge: ResizeEdge,
    cursor: CursorStyle,
    needs_alpha_hit_surface: bool,
    cx: &mut Context<'_, AppWorkspaceView>,
    position: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> AnyElement {
    position(div().id(id).absolute().cursor(cursor))
        // Minimal 1/255 alpha (`0.004`) keeps outer border-straddling strips invisible while
        // preventing macOS WindowServer from passing hover cursors and clicks through clear pixels.
        .when(needs_alpha_hit_surface, |d| {
            d.bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.004))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                let _ = this.cancel_pending_geometry();
                this.hover_expanded_panel = false;
                this.is_focused = true;
                this.hover_left_at = None;
                this.sync_stage_min_visual_size(cx);
                reset_blind_drag_click_guard();
                USER_RESIZE_ARMED.store(true, Ordering::Release);
                cbx_ui_primitives::request_active_input_promotion();
                cx.stop_propagation();
                start_borderless_window_resize(native_edge, gpui_edge, window);
            }),
        )
        .into_any_element()
}
