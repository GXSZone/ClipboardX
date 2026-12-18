//! Shared floating modal shells, dismissible backdrops, and tonal action buttons reused
//! across history dialogs, batch operations, context menus, and the LAN quick-drop modal.

use cbx_shell_fsm::FocusTarget;
use cbx_ui_primitives::{
    ThemePalette, is_blind_dragging, reset_blind_drag_click_guard, spx, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, FontWeight, Hsla, MouseButton, MouseDownEvent, SharedString,
    Stateful, Window, div, px,
};

/// Single highest-priority transient overlay or inline editor active inside `HistoryPanel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ActiveOverlay {
    None,
    LanDrop,
    ColorPicker,
    BatchGroup,
    ConfirmClear,
    ToolboxPopover,
    TextCleanPopover,
    GroupPopover,
    ExternalContextMenu,
    VaultEditor,
    ContentEditor,
    OrganizeEditor,
}

impl ActiveOverlay {
    pub(super) const fn focus_target(self) -> Option<FocusTarget> {
        match self {
            Self::None => None,
            Self::LanDrop
            | Self::ColorPicker
            | Self::BatchGroup
            | Self::ConfirmClear
            | Self::VaultEditor
            | Self::ContentEditor
            | Self::OrganizeEditor => Some(FocusTarget::ModalEditor),
            Self::ToolboxPopover
            | Self::TextCleanPopover
            | Self::GroupPopover
            | Self::ExternalContextMenu => Some(FocusTarget::ContextPopover),
        }
    }
}

/// Computes a deterministic content fingerprint for readonly preview textarea synchronization
/// without relying on heap pointer addresses that can alias after reallocations.
pub(super) fn preview_text_fingerprint(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in text.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Borderless elevated floating modal card (`r=14 bg_window modal_menu_shadows`) that absorbs
/// pointer presses so clicking inside does not trigger the outer backdrop dismiss handler.
pub(super) fn floating_modal_card(
    id: &'static str,
    width_px: f32,
    pad_y: f32,
    pad_x: f32,
    gap_px: f32,
    ui_scale: f32,
    palette: &ThemePalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .occlude()
        .w(px(spx(ui_scale, width_px)))
        .max_w_full()
        .rounded(px(spx(ui_scale, 14.0)))
        .bg(palette.bg_window)
        .shadow(palette.modal_menu_shadows())
        .py(px(spx(ui_scale, pad_y)))
        .px(px(spx(ui_scale, pad_x)))
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, gap_px)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Full-bleed transparent centering backdrop for floating modals that dismisses on outside click.
pub(super) fn centered_modal_overlay(
    backdrop_id: &'static str,
    pad_x: f32,
    card: impl IntoElement,
    ui_scale: f32,
    on_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(backdrop_id)
        .occlude()
        .absolute()
        .inset_0()
        .px(px(spx(ui_scale, pad_x)))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, on_dismiss)
        .child(card)
        .into_any_element()
}

/// Full-bleed transparent popover backdrop that dismisses on either left or right outside clicks.
pub(super) fn dismissible_popover_backdrop(
    backdrop_id: &'static str,
    card: impl IntoElement,
    on_left_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    on_right_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(backdrop_id)
        .occlude()
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, on_left_dismiss)
        .on_mouse_down(MouseButton::Right, on_right_dismiss)
        .child(card)
        .into_any_element()
}

/// Borderless rounded action button used inside history modals and the inline content editor.
#[expect(
    clippy::too_many_arguments,
    reason = "modal action button binds selector id, label, dimensions, typography, colors, scale, and click handler"
)]
pub(super) fn modal_action_btn(
    id: impl Into<SharedString>,
    label: impl Into<String>,
    height_px: f32,
    pad_x: f32,
    font_px: f32,
    bg: Hsla,
    fg: Hsla,
    weight: FontWeight,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let shared_id: SharedString = id.into();
    let debug_id = shared_id.clone();
    div()
        .id(shared_id)
        .debug_selector(move || debug_id.to_string())
        .cursor_pointer()
        .flex_shrink_0()
        .h(px(spx(ui_scale, height_px)))
        .px(px(spx(ui_scale, pad_x)))
        .rounded(px(spx(ui_scale, 8.0)))
        .bg(bg)
        .hover(|s| s.opacity(0.88))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(ui_scale, font_px)))
        .line_height(px(spx(ui_scale, font_px + 3.5)))
        .font_weight(weight)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !is_blind_dragging() && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label.into())
        .into_any_element()
}
