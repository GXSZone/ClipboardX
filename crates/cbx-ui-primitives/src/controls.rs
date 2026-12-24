//! Unified UI scale helpers, process-wide `WindowInputArbiter` shielding primitives,
//! selectable read-only text surfaces, and borderless tonal control components.

use std::rc::Rc;
use std::sync::{Mutex, OnceLock, PoisonError};

use cbx_domain::{
    AppConfig, BlindDragMoveDecision, BlindDragOrigin, HotkeyKeyDecision, LayoutSpec,
    WindowInputArbiter,
};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, Hsla, KeyDownEvent, MouseButton,
    SharedString, Styled, Window, div, px, relative,
};

use crate::theme::ThemePalette;

/// Uniform `90%..=150%` UI scaling helper snapping logical sizes onto a crisp half-pixel grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiScale(pub f32);

impl Default for UiScale {
    fn default() -> Self {
        Self(1.0)
    }
}

impl UiScale {
    pub fn from_config(config: &AppConfig) -> Self {
        Self(config.ui_scale_factor())
    }

    pub fn from_percent(percent: u16) -> Self {
        let clamped = percent.clamp(AppConfig::UI_SCALE_MIN, AppConfig::UI_SCALE_MAX);
        Self(f32::from(clamped) / 100.0)
    }

    #[inline]
    pub fn factor(self) -> f32 {
        self.0
    }

    #[inline]
    pub fn px(self, base: f32) -> f32 {
        spx(self.0, base)
    }
}

/// Scales `base` by `ui_scale` and snaps to the nearest `0.5px` logical grid boundary.
#[inline]
pub fn spx(ui_scale: f32, base: f32) -> f32 {
    ((base * ui_scale) * 2.0).round() / 2.0
}

static WINDOW_INPUT_ARBITER: OnceLock<Mutex<WindowInputArbiter>> = OnceLock::new();

/// Invokes `f` under the process-wide [`WindowInputArbiter`] lock so blind window dragging,
/// text-input selection shielding, and hotkey-hold focus guards share one SSOT state machine.
fn with_input_arbiter<R>(f: impl FnOnce(&mut WindowInputArbiter) -> R) -> R {
    let lock = WINDOW_INPUT_ARBITER.get_or_init(|| Mutex::new(WindowInputArbiter::new()));
    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut guard)
}

/// Arms a shell blind-drag candidate from logical pointer and physical screen coordinates.
pub fn arm_shell_blind_drag(origin: BlindDragOrigin) {
    with_input_arbiter(|arbiter| arbiter.on_shell_mouse_down(origin));
}

/// Evaluates an active pointer-move frame against the blind-drag threshold.
pub fn evaluate_shell_blind_drag_move(
    left_pressed: bool,
    window_x: f32,
    window_y: f32,
    screen_cursor: Option<(i32, i32)>,
) -> BlindDragMoveDecision {
    with_input_arbiter(|arbiter| {
        arbiter.on_pointer_move(left_pressed, window_x, window_y, screen_cursor)
    })
}

/// Completes the current pointer press/drag cycle, returning `true` if a drag moved the window.
pub fn finish_shell_blind_drag() -> bool {
    with_input_arbiter(WindowInputArbiter::on_pointer_up)
}

/// Returns whether a blind window drag is currently in progress.
pub fn is_blind_dragging() -> bool {
    with_input_arbiter(|arbiter| arbiter.is_blind_dragging())
}

/// Returns `true` if the latest pointer press-move-release cycle was consumed by a blind
/// window drag (`>= 4px` movement), preventing accidental item activation or button clicks.
pub fn was_blind_drag_consumed() -> bool {
    with_input_arbiter(|arbiter| arbiter.was_blind_drag_consumed())
}

/// Resets blind-drag consumption flags on a fresh left-button press inside an interactive row or pill.
pub fn reset_blind_drag_click_guard() {
    with_input_arbiter(WindowInputArbiter::on_interactive_mouse_down);
}

/// Arms hotkey hold protection on the shared [`WindowInputArbiter`], blocking search-input focus
/// and repeat keystroke leakage until the physical trigger key lifts.
pub fn arm_hotkey_hold(hotkey_spec: &str) -> bool {
    with_input_arbiter(|arbiter| arbiter.arm_hotkey_hold(hotkey_spec))
}

/// Returns whether the search box is currently permitted to claim keyboard focus.
pub fn allows_search_focus() -> bool {
    with_input_arbiter(|arbiter| arbiter.allows_search_focus())
}

/// Returns whether the global toggle hotkey main trigger key is still guarded as held.
pub fn is_hotkey_held() -> bool {
    with_input_arbiter(|arbiter| arbiter.is_hotkey_held())
}

/// Arbitrates a panel key-down event against active hotkey hold protection.
pub fn handle_hotkey_key_down(key: &str) -> HotkeyKeyDecision {
    with_input_arbiter(|arbiter| arbiter.on_key_down(key))
}

/// Polls physical trigger-key release; returns `true` once when focus should hand off to search.
pub fn poll_hotkey_physical_release(main_key_physically_held: bool) -> bool {
    with_input_arbiter(|arbiter| arbiter.on_hotkey_physical_poll(main_key_physically_held))
}

/// Resets all transient keyboard and pointer guards when the floating panel hides or enters standby.
pub fn reset_window_input_arbiter() {
    with_input_arbiter(WindowInputArbiter::on_window_hidden_or_standby);
}

/// Requests promoting the main floating panel from passive-overlay mode into active-input mode
/// so OS foreground focus and IME composition attach to a newly focused text input.
pub fn request_active_input_promotion() {
    with_input_arbiter(WindowInputArbiter::request_active_input_promotion);
}

/// Atomically consumes any pending active-input promotion request.
pub fn take_active_input_promotion_request() -> bool {
    with_input_arbiter(WindowInputArbiter::take_active_input_promotion_request)
}

/// Extracts the currently selected non-empty text slice from a read-only `TextareaState`.
pub fn selected_textarea_snippet(state: &Entity<TextareaState>, cx: &App) -> Option<String> {
    let selected = state.read(cx).selected_text().to_string();
    if selected.is_empty() {
        None
    } else {
        Some(selected)
    }
}

/// Synchronizes a read-only `TextareaState` only when its content actually changed,
/// preserving any active user text selection across re-renders.
pub fn sync_readonly_textarea(
    state: &Entity<TextareaState>,
    value: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let unchanged = state.read(cx).value().as_ref() == value;
    if !unchanged {
        let next = value.to_owned();
        state.update(cx, |st, cx| {
            st.set_value(next, window, cx);
        });
    }
}

/// Callback invoked when copying a highlighted text selection silently (suppressed from history).
pub type CopySelectedCallback = Rc<dyn Fn(String, &mut App)>;

/// Configuration for [`render_selectable_text_box`].
pub struct SelectableTextSpec {
    pub font_px: f32,
    pub line_px: f32,
    pub font_family: SharedString,
    pub text_color: Hsla,
    pub primary_modifier_is_command: bool,
}

/// Renders a borderless, transparent, read-only selectable multi-line text area shielded
/// from outer blind window dragging and native drag hitboxes so users can highlight and
/// copy partial snippets freely.
pub fn render_selectable_text_box(
    id: impl Into<ElementId>,
    state: &Entity<TextareaState>,
    spec: SelectableTextSpec,
    on_copy_selected: CopySelectedCallback,
) -> AnyElement {
    let state_for_key = state.clone();
    let use_cmd = spec.primary_modifier_is_command;
    div()
        .id(id)
        .occlude()
        .size_full()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            with_input_arbiter(WindowInputArbiter::on_text_input_mouse_down);
            cx.stop_propagation();
        })
        .capture_key_down(move |ev: &KeyDownEvent, _, cx| {
            let ks = &ev.keystroke;
            let primary_mod = if use_cmd {
                ks.modifiers.platform && !ks.modifiers.control
            } else {
                ks.modifiers.control && !ks.modifiers.alt
            };
            if primary_mod
                && !ks.modifiers.shift
                && ks.key.eq_ignore_ascii_case("c")
                && let Some(selected) = selected_textarea_snippet(&state_for_key, cx)
            {
                on_copy_selected(selected, cx);
                cx.stop_propagation();
            }
        })
        .child(
            Textarea::new(state)
                .appearance(false)
                .bordered(false)
                .readonly(true)
                .h(relative(1.0))
                .p_0()
                .font_family(spec.font_family)
                .text_size(px(spec.font_px))
                .line_height(px(spec.line_px))
                .text_color(spec.text_color),
        )
        .into_any_element()
}

/// Wraps an interactive text input container so mouse-drag text selection never triggers window dragging.
pub fn input_shield(id: impl Into<ElementId>, inner: AnyElement) -> AnyElement {
    div()
        .id(id)
        .w_full()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            with_input_arbiter(WindowInputArbiter::on_text_input_mouse_down);
            cx.stop_propagation();
        })
        .child(inner)
        .into_any_element()
}

/// Full-viewport multi-line `Textarea` wrapper preserving `100%` parent height so soft-wrapped
/// lines are never clipped while isolating pointer selection from blind window dragging.
pub fn textarea_shield(id: impl Into<ElementId>, inner: AnyElement) -> AnyElement {
    div()
        .id(id)
        .occlude()
        .size_full()
        .min_h_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            with_input_arbiter(WindowInputArbiter::on_text_input_mouse_down);
            cx.stop_propagation();
        })
        .child(inner)
        .into_any_element()
}

/// Shared close button / dismiss action callback signature.
pub type CloseCallback = Rc<dyn Fn(&mut Window, &mut App)>;
/// Shared segmented control click handler signature.
pub type SegmentClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Renders a scaled borderless pill toggle track without wiring click handlers.
pub fn scaled_toggle_track(enabled: bool, ui_scale: f32, palette: &ThemePalette) -> Div {
    div()
        .w(px(spx(ui_scale, LayoutSpec::TOGGLE_WIDTH)))
        .h(px(spx(ui_scale, LayoutSpec::TOGGLE_HEIGHT)))
        .flex_shrink_0()
        .rounded(px(999.0))
        .bg(if enabled {
            palette.accent_green
        } else {
            palette.toggle_off
        })
        .p(px(spx(ui_scale, 2.0)))
        .flex()
        .items_center()
        .justify_end()
        .when(!enabled, |el| el.justify_start())
        .child(
            div()
                .size(px(spx(ui_scale, LayoutSpec::TOGGLE_KNOB_SIZE)))
                .rounded(px(999.0))
                .bg(gpui_kit::rgb(0xFFFFFF)),
        )
}

/// Advances `current` cyclically to the next element in `options`.
pub fn next_cycle<T: Copy + PartialEq>(options: &[T], current: T) -> T {
    if options.is_empty() {
        return current;
    }
    let idx = options
        .iter()
        .position(|&v| v == current)
        .map(|i| (i + 1) % options.len())
        .unwrap_or(0);
    options.get(idx).copied().unwrap_or(current)
}

#[cfg(test)]
mod tests {
    use cbx_domain::WindowInputPhase;

    use super::*;

    #[test]
    fn ui_scale_clamps_range_and_snaps_to_half_pixel_grid() {
        assert_eq!(spx(1.0, 12.0), 12.0);
        assert_eq!(spx(1.15, 13.0), 15.0);
        assert_eq!(spx(1.25, 13.0), 16.5);
        assert_eq!(spx(0.9, 11.0), 10.0);

        let low = UiScale::from_percent(50);
        assert!((low.factor() - 0.90).abs() < 1e-4);
        let high = UiScale::from_percent(250);
        assert!((high.factor() - 1.50).abs() < 1e-4);
    }

    #[test]
    fn next_cycle_wraps_and_handles_missing_or_empty() {
        const OPTS: &[u32] = &[7, 30, 90, 365, 0];
        assert_eq!(next_cycle(OPTS, 7), 30);
        assert_eq!(next_cycle(OPTS, 365), 0);
        assert_eq!(next_cycle(OPTS, 0), 7);
        assert_eq!(next_cycle(OPTS, 999), 7);
        assert_eq!(next_cycle(&[], 42_u32), 42);
    }

    #[test]
    fn shared_arbiter_bridge_coordinates_blind_drag_shield_and_hotkey_hold() {
        reset_window_input_arbiter();
        assert!(!is_blind_dragging());
        assert!(!was_blind_drag_consumed());
        assert!(allows_search_focus());

        assert!(arm_hotkey_hold("Alt+V"));
        assert!(is_hotkey_held());
        assert!(!allows_search_focus());
        assert_eq!(
            handle_hotkey_key_down("v"),
            HotkeyKeyDecision::SwallowRepeat
        );
        assert!(poll_hotkey_physical_release(false));
        assert!(!is_hotkey_held());
        assert!(allows_search_focus());

        arm_shell_blind_drag(BlindDragOrigin {
            window_x: 10.0,
            window_y: 10.0,
            screen_cursor: Some((100, 100)),
            visual_origin: Some((90, 90)),
            scale_factor: 1.0,
        });
        assert_eq!(
            evaluate_shell_blind_drag_move(true, 16.0, 10.0, Some((106, 100))),
            BlindDragMoveDecision::MoveVisualTo { x: 96, y: 90 }
        );
        assert!(is_blind_dragging());
        assert!(was_blind_drag_consumed());

        assert!(finish_shell_blind_drag());
        assert!(!is_blind_dragging());
        assert!(was_blind_drag_consumed());

        with_input_arbiter(WindowInputArbiter::on_text_input_mouse_down);
        assert_eq!(
            with_input_arbiter(|a| a.phase()),
            WindowInputPhase::TextInputShielded
        );
        arm_shell_blind_drag(BlindDragOrigin {
            window_x: 40.0,
            window_y: 60.0,
            screen_cursor: None,
            visual_origin: None,
            scale_factor: 1.0,
        });
        assert_eq!(
            with_input_arbiter(|a| a.phase()),
            WindowInputPhase::BlindDragArmed
        );
        assert!(!was_blind_drag_consumed());

        reset_window_input_arbiter();
    }
}
