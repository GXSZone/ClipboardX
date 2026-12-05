//! Modal confirmation dialogs and card context menus driven by `cbx-shell-fsm`.

use cbx_ui_primitives::{
    AppIcon, ClickCallback, GlassTokens, UiScale, danger_action_button, render_icon,
    secondary_pill_button, ui_weight_bold, with_alpha,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, BoxShadow, FocusHandle, MouseButton, div, point, px};

use crate::i18n::CopyBook;

/// Renders the confirmation modal guarding one-click history clearing (keeping favorites and accounts).
pub fn render_quick_clear_confirm_modal(
    copy: CopyBook,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
    overlay_focus: &FocusHandle,
    on_cancel: ClickCallback,
    on_confirm: ClickCallback,
) -> AnyElement {
    let backdrop = with_alpha(gpui_kit::black(), if glass.is_dark { 0.48 } else { 0.24 });

    div()
        .id("quick-clear-confirm-backdrop")
        .track_focus(overlay_focus)
        .absolute()
        .inset_0()
        .bg(backdrop)
        .flex()
        .items_center()
        .justify_center()
        .px(scale.px(24.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .w(scale.px(380.0))
                .max_w_full()
                .p(scale.px(18.0))
                .rounded(scale.radius(16.0))
                .bg(glass.popover_bg)
                .border(px(1.0))
                .border_color(glass.popover_border)
                .shadow(vec![BoxShadow {
                    color: with_alpha(gpui_kit::black(), 0.26),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .flex()
                .flex_col()
                .gap(scale.px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(scale.px(10.0))
                        .child(
                            div()
                                .w(scale.px(32.0))
                                .h(scale.px(32.0))
                                .rounded(scale.radius(10.0))
                                .bg(with_alpha(glass.danger_text, 0.12))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(render_icon(
                                    AppIcon::Trash,
                                    scale.px(16.0),
                                    glass.danger_text,
                                )),
                        )
                        .child(
                            div()
                                .text_size(scale.font(14.0))
                                .line_height(scale.px(20.0))
                                .font_weight(ui_weight_bold(prefer_semibold))
                                .text_color(glass.text_strong)
                                .child(copy.clear_history_title()),
                        ),
                )
                .child(
                    div()
                        .text_size(scale.font(12.0))
                        .line_height(scale.px(18.0))
                        .text_color(glass.text_secondary)
                        .child(copy.clear_history_desc()),
                )
                .child(
                    div()
                        .w_full()
                        .pt(scale.px(4.0))
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(scale.px(8.0))
                        .child(secondary_pill_button(
                            "quick-clear-cancel",
                            copy.cancel(),
                            None,
                            false,
                            glass,
                            scale,
                            on_cancel,
                        ))
                        .child(danger_action_button(
                            "quick-clear-confirm",
                            copy.confirm_clear(),
                            Some(AppIcon::Trash),
                            glass,
                            scale,
                            prefer_semibold,
                            on_confirm,
                        )),
                ),
        )
        .into_any_element()
}
