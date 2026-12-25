//! Single Source of Truth keyboard focus driver for ClipboardX UI crates.
//!
//! This module is the **only** UI module permitted to invoke GPUI window or input
//! focus transfer methods, keeping live toolkit focus synchronized with [`cbx_shell_fsm::FocusStack`].

use cbx_shell_fsm::{FocusStack, FocusTarget};
use cbx_ui_primitives::request_active_input_promotion;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::{App, Entity, FocusHandle, Window};

/// Transfers keyboard focus to a raw [`FocusHandle`] without modifying stack state.
pub fn focus_raw_handle(handle: &FocusHandle, window: &mut Window, cx: &mut App) {
    window.focus(handle, cx);
}

/// Transfers keyboard focus to `handle` while recording `target` at the top of `stack`.
pub fn push_and_focus_handle(
    stack: &mut FocusStack,
    target: FocusTarget,
    handle: &FocusHandle,
    window: &mut Window,
    cx: &mut App,
) {
    stack.push(target);
    window.focus(handle, cx);
}

/// Focuses a single-line [`InputState`] and updates `stack` when provided.
pub fn focus_text_input(
    input: &Entity<InputState>,
    target: Option<(&mut FocusStack, FocusTarget)>,
    window: &mut Window,
    cx: &mut App,
) {
    request_active_input_promotion();
    if let Some((stack, focus_target)) = target {
        stack.push(focus_target);
    }
    input.update(cx, |state, cx| {
        state.focus(window, cx);
    });
}

/// Focuses a single-line [`InputState`] without asking for active input: the window keeps its
/// OS focus state and the input session alone decides whether the panel activates.
pub fn focus_text_input_in_place(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |state, cx| {
        state.focus(window, cx);
    });
}

/// Focuses a multi-line [`TextareaState`] and updates `stack` when provided.
pub fn focus_textarea(
    textarea: &Entity<TextareaState>,
    target: Option<(&mut FocusStack, FocusTarget)>,
    window: &mut Window,
    cx: &mut App,
) {
    request_active_input_promotion();
    if let Some((stack, focus_target)) = target {
        stack.push(focus_target);
    }
    textarea.update(cx, |state, cx| {
        state.focus(window, cx);
    });
}
