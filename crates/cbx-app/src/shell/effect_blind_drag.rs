//! Non-reentrant shell pointer bridge forwarding borderless blind-drag gestures into the
//! process-wide `WindowInputArbiter` and coalescing OS window moves via generation tokens.
//!
//! Moved verbatim from `shell/effect_executor.rs`; behavior is unchanged.

use std::cell::Cell;
use std::rc::Rc;

use cbx_model::{BlindDragMoveDecision, BlindDragOrigin};
use cbx_ui_primitives::{
    arm_shell_blind_drag, evaluate_shell_blind_drag_move, finish_shell_blind_drag,
};
use gpui_kit::{App, MouseButton, MouseMoveEvent, Pixels, Point, Window};

use crate::platform_bridge::{global_platform_bundle, uses_toolkit_window_move_for_blind_drag};

use super::bump_effect_gen;

/// Non-reentrant shell pointer bridge forwarding borderless blind-drag gestures into the
/// process-wide `WindowInputArbiter` and coalescing OS window moves via generation tokens.
#[derive(Clone, Default)]
pub(in crate::shell) struct BlindDragTracker {
    move_gen: Rc<Cell<u64>>,
}

impl BlindDragTracker {
    pub(in crate::shell) fn new() -> Self {
        Self {
            move_gen: Rc::new(Cell::new(0)),
        }
    }

    pub(in crate::shell) fn move_gen(&self) -> &Rc<Cell<u64>> {
        &self.move_gen
    }

    pub(in crate::shell) fn on_mouse_down(&mut self, position: Point<Pixels>, scale_factor: f32) {
        let platform = global_platform_bundle();
        arm_shell_blind_drag(BlindDragOrigin {
            window_x: f32::from(position.x),
            window_y: f32::from(position.y),
            screen_cursor: platform.display.cursor_screen_pos(),
            visual_origin: platform.window_frame.main_window_visual_origin(),
            scale_factor,
        });
    }

    /// Completes the current pointer press/drag cycle and returns `true` if the window moved.
    pub(in crate::shell) fn on_mouse_up(&mut self) -> bool {
        finish_shell_blind_drag()
    }

    pub(in crate::shell) fn on_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let left_pressed = ev.pressed_button == Some(MouseButton::Left);
        let screen_cursor = global_platform_bundle().display.cursor_screen_pos();
        let decision = evaluate_shell_blind_drag_move(
            left_pressed,
            f32::from(ev.position.x),
            f32::from(ev.position.y),
            screen_cursor,
        );
        match decision {
            BlindDragMoveDecision::Idle => false,
            BlindDragMoveDecision::MoveVisualTo { x, y } => {
                let (guard_cell, token) = bump_effect_gen(&self.move_gen);
                cx.spawn(async move |_| {
                    if guard_cell.get() == token {
                        let _ = global_platform_bundle()
                            .window_frame
                            .move_main_window_visual_to(x, y);
                    }
                })
                .detach();
                true
            }
            BlindDragMoveDecision::StartNativeDrag => {
                if uses_toolkit_window_move_for_blind_drag() {
                    window.start_window_move();
                } else {
                    let (guard_cell, token) = bump_effect_gen(&self.move_gen);
                    cx.spawn(async move |_| {
                        if guard_cell.get() == token {
                            global_platform_bundle()
                                .window_frame
                                .begin_native_window_drag();
                        }
                    })
                    .detach();
                }
                true
            }
        }
    }
}
