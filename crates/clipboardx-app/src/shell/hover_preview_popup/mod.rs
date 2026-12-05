//! Non-activating pooled Liquid Glass v2 hover preview popup window.
//!
//! Split into dedicated submodules:
//! - [`geometry`]: adaptive card dimensions, content descriptors, and selectable text extraction.
//! - [`render_cards`]: Liquid Glass v2 smart card bodies (color, URL, JWT, image/OCR, code, vault).

mod geometry;
mod render_cards;

use std::rc::Rc;
use std::time::{Duration, Instant};

use clipboardx_model::{AppConfig, ClipboardPayload, PlatformBridge};
use clipboardx_platform::{
    HoverPopupPlacement, activate_hover_preview_popup, cursor_screen_y, is_cursor_over_own_window,
    is_left_mouse_button_down, is_own_process_foreground, position_hover_preview_popup,
    restore_main_window_focus_from_hover_preview,
};
use gpui_kit::component::input::TextareaState;
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, Focusable, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render,
    SharedString, Task, Window, div, px,
};

use crate::icons::sync_readonly_textarea;
use crate::shell::spring::{SpringConfig, SpringState};
use crate::shell::window_shadow_margin;
use crate::state::AppRuntime;
use crate::theme::{MotionSpec, ThemePalette, ThemeSignature, lerp_f32};

pub use self::geometry::{
    HOVER_CARD_GAP, HOVER_CARD_RADIUS, HOVER_POPUP_CANVAS_HEIGHT, HOVER_POPUP_CANVAS_WIDTH,
    HoverPreviewContent, HoverPreviewSpec, compute_spec_geometry,
    compute_spec_geometry_with_height,
};

use self::geometry::extract_hover_selectable_text;

/// Borderless smart hover preview window:
/// - Shown with `SWP_NOACTIVATE` so glancing or scrubbing rows never steals main-panel focus;
/// - Direct clicks activate the popup so native text-selection highlights render clearly and
///   `Ctrl/Cmd+C` copies selected snippets silently without polluting clipboard history;
/// - Supports bottom drag-to-resize height with silent persistence and double-click auto-reset.
pub struct HoverPreviewPopupView {
    pub(super) runtime: Rc<AppRuntime>,
    pub(super) spec: HoverPreviewSpec,
    pub(super) selectable_text: Entity<TextareaState>,
    cached_theme_sig: ThemeSignature,
    cached_palette: ThemePalette,
    entrance_spring: Option<(SpringState, Instant)>,
    entrance_frame_scheduled: bool,
    pointer_inside: bool,
    pub(super) resizing_height: Option<(i32, f32)>,
    resize_finished_at: Option<Instant>,
    copied_feedback: Option<(SharedString, Instant)>,
    feedback_clear_task: Option<Task<()>>,
}

impl HoverPreviewPopupView {
    pub fn new(
        runtime: Rc<AppRuntime>,
        spec: HoverPreviewSpec,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let cfg = runtime.snapshot_config();
        let theme_sig = ThemeSignature::from_config(&cfg, window.appearance());
        let palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        let initial_text = extract_hover_selectable_text(&spec, cfg.mask_sensitive_preview);
        let selectable_text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .default_value(initial_text)
        });
        // Pre-focus the read-only textarea inside this popup window (in-window logical focus only;
        // does not steal OS foreground activation) so the very first mouse drag selects text immediately.
        let text_focus = selectable_text.read(cx).focus_handle(cx);
        window.focus(&text_focus, cx);
        cx.notify();
        let entrance_spring = if cfg.smooth_collapse_animation {
            Some((
                SpringState::new(0.0, 1.0, SpringConfig::popover_bounce()),
                Instant::now(),
            ))
        } else {
            None
        };
        Self {
            runtime,
            spec,
            selectable_text,
            cached_theme_sig: theme_sig,
            cached_palette: palette,
            entrance_spring,
            entrance_frame_scheduled: false,
            pointer_inside: false,
            resizing_height: None,
            resize_finished_at: None,
            copied_feedback: None,
            feedback_clear_task: None,
        }
    }

    fn schedule_entrance_frame(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if self.entrance_frame_scheduled || self.entrance_spring.is_none() {
            return;
        }
        self.entrance_frame_scheduled = true;
        let weak = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.entrance_frame_scheduled = false;
                if let Some((mut spring, last_at)) = this.entrance_spring {
                    let now = Instant::now();
                    let dt = now.saturating_duration_since(last_at).as_secs_f32();
                    spring.step(dt);
                    if spring.is_settled() {
                        this.entrance_spring = None;
                    } else {
                        this.entrance_spring = Some((spring, now));
                        this.schedule_entrance_frame(window, cx);
                    }
                    cx.notify();
                }
            });
        });
    }

    pub fn update_spec(
        &mut self,
        spec: HoverPreviewSpec,
        animate_entrance: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let cfg = self.runtime.snapshot_config();
        let next_sig = ThemeSignature::from_config(&cfg, window.appearance());
        if next_sig != self.cached_theme_sig {
            self.cached_theme_sig = next_sig;
            self.cached_palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        }
        let next_text = extract_hover_selectable_text(&spec, cfg.mask_sensitive_preview);
        sync_readonly_textarea(&self.selectable_text, &next_text, window, cx);
        let text_focus = self.selectable_text.read(cx).focus_handle(cx);
        window.focus(&text_focus, cx);
        self.spec = spec;
        self.resizing_height = None;
        self.resize_finished_at = None;
        self.copied_feedback = None;
        self.feedback_clear_task = None;
        if animate_entrance && cfg.smooth_collapse_animation {
            self.entrance_spring = Some((
                SpringState::new(0.0, 1.0, SpringConfig::popover_bounce()),
                Instant::now(),
            ));
        } else {
            self.entrance_spring = None;
        }
        cx.notify();
    }

    pub fn set_opened_on_left(&mut self, on_left: bool, cx: &mut Context<'_, Self>) {
        if self.spec.opened_on_left != on_left {
            self.spec.opened_on_left = on_left;
            cx.notify();
        }
    }

    pub fn is_pointer_inside(&self) -> bool {
        self.pointer_inside || self.is_resize_guard_active()
    }

    pub fn is_resizing_height(&self) -> bool {
        self.resizing_height.is_some()
    }

    /// Returns `true` while actively dragging the bottom height handle, or during a short
    /// post-release grace period so overshooting past the maximum height never dismisses the card.
    pub fn is_resize_guard_active(&self) -> bool {
        self.resizing_height.is_some()
            || self
                .resize_finished_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(650))
    }

    pub fn clear_pointer_inside(&mut self) {
        self.pointer_inside = false;
        self.resizing_height = None;
        self.resize_finished_at = None;
    }

    /// Polls global screen cursor & left-button state while resizing so dragging beyond the
    /// card's bottom edge smoothly clamps at bounds and commits cleanly on release anywhere.
    pub fn poll_height_resize(
        &mut self,
        left_button_down: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.resizing_height.is_none() {
            return false;
        }
        if !left_button_down {
            self.finish_height_resize(cx);
            return false;
        }
        if let Some(cur_y) = cursor_screen_y() {
            self.apply_height_resize_screen_y(cur_y, window, cx);
        }
        true
    }

    fn sync_popup_hitbox(&self, window: &Window) {
        let scale = window.scale_factor().max(0.5);
        let geom = self.spec.geometry;
        let placement = HoverPopupPlacement {
            phys_canvas_w: (HOVER_POPUP_CANVAS_WIDTH * scale).round() as i32,
            phys_canvas_h: (HOVER_POPUP_CANVAS_HEIGHT * scale).round() as i32,
            phys_card_w: (geom.card_w * scale).round() as i32,
            phys_card_h: (geom.card_h * scale).round() as i32,
            phys_card_radius: (HOVER_CARD_RADIUS * scale).round() as i32,
            phys_shadow_margin: (window_shadow_margin() * scale).round() as i32,
            phys_row_center_y: self.spec.anchor_row_center_y,
            gap_phys: (HOVER_CARD_GAP * scale).round() as i32,
        };
        let _ = position_hover_preview_popup(placement);
    }

    pub(super) fn start_height_resize(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        cx.stop_propagation();
        if ev.click_count >= 2 {
            // Double-click resets the custom height back to adaptive sizing.
            self.resizing_height = None;
            self.resize_finished_at = Some(Instant::now());
            self.runtime.persist_hover_preview_height(None);
            self.spec.geometry = compute_spec_geometry(&self.spec.content);
            self.sync_popup_hitbox(window);
            cx.notify();
            return;
        }
        let start_y = cursor_screen_y().unwrap_or_else(|| f32::from(ev.position.y).round() as i32);
        self.resize_finished_at = None;
        self.resizing_height = Some((start_y, self.spec.geometry.card_h));
        cx.notify();
    }

    fn apply_height_resize_screen_y(
        &mut self,
        cur_y: i32,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((start_y, start_h)) = self.resizing_height else {
            return;
        };
        let scale = window.scale_factor().max(0.5);
        // The card is vertically centered in the fixed pooled canvas, so multiplying vertical
        // cursor delta by 2.0 keeps the bottom handle locked 1:1 under the pointer without
        // moving the outer OS window.
        let delta_logical = ((cur_y - start_y) as f32 / scale) * 2.0;
        let next_h = AppConfig::clamp_hover_preview_height(start_h + delta_logical)
            .min(HOVER_POPUP_CANVAS_HEIGHT);
        if (next_h - self.spec.geometry.card_h).abs() >= 1.0 {
            self.spec.geometry.card_h = next_h;
            self.sync_popup_hitbox(window);
            cx.notify();
        }
    }

    fn update_height_resize(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.resizing_height.is_none() {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.finish_height_resize(cx);
            return;
        }
        let cur_y = cursor_screen_y().unwrap_or_else(|| f32::from(ev.position.y).round() as i32);
        self.apply_height_resize_screen_y(cur_y, window, cx);
    }

    fn finish_height_resize(&mut self, cx: &mut Context<'_, Self>) {
        if self.resizing_height.take().is_some() {
            self.resize_finished_at = Some(Instant::now());
            self.runtime
                .persist_hover_preview_height(Some(self.spec.geometry.card_h));
            cx.notify();
        }
    }

    pub(super) fn copy_text_with_feedback(
        &mut self,
        key: impl Into<SharedString>,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        let payload = ClipboardPayload::Text { plain: text };
        let _ = PlatformBridge::write_clipboard(self.runtime.platform.as_ref(), &payload);
        let key_shared: SharedString = key.into();
        self.copied_feedback = Some((key_shared, Instant::now()));
        cx.notify();

        self.feedback_clear_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1550))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view
                    .copied_feedback
                    .as_ref()
                    .is_some_and(|(_, at)| at.elapsed() >= Duration::from_millis(1500))
                {
                    view.copied_feedback = None;
                    cx.notify();
                }
            });
        }));
    }

    fn active_copied_key(&mut self) -> Option<SharedString> {
        if let Some((key, at)) = &self.copied_feedback {
            if at.elapsed() < Duration::from_millis(1500) {
                return Some(key.clone());
            }
            self.copied_feedback = None;
        }
        None
    }
}

impl Render for HoverPreviewPopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let cfg = self.runtime.snapshot_config();
        let next_sig = ThemeSignature::from_config(&cfg, window.appearance());
        if next_sig != self.cached_theme_sig {
            self.cached_theme_sig = next_sig;
            self.cached_palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        }
        let palette = self.cached_palette.clone();
        let glass = palette.glass_for_config(&cfg);
        let geom = self.spec.geometry;
        let copied_key = self.active_copied_key();

        let p = if let Some((mut spring, last_at)) = self.entrance_spring {
            let dt = Instant::now()
                .saturating_duration_since(last_at)
                .as_secs_f32();
            let pos = if dt > 0.0 {
                spring.step(dt)
            } else {
                spring.position
            };
            self.schedule_entrance_frame(window, cx);
            pos
        } else {
            1.0
        };

        let on_left = self.spec.opened_on_left;
        let slide_from = if on_left {
            MotionSpec::IMAGE_HOVER_SLIDE_X
        } else {
            -MotionSpec::IMAGE_HOVER_SLIDE_X
        };
        let slide_x = lerp_f32(slide_from, 0.0, p);
        let cur_opacity = lerp_f32(0.72, 1.0, p.clamp(0.0, 1.0));
        let interior = self.render_card_interior(copied_key.as_deref(), &palette, &glass, cx);
        let inner_radius = (HOVER_CARD_RADIUS - 1.25).max(0.0);

        div()
            .id("hover-preview-host")
            .size_full()
            .p(px(window_shadow_margin()))
            .bg(gpui_kit::transparent_black())
            .flex()
            .items_center()
            .when(on_left, |d| d.justify_end())
            .when(!on_left, |d| d.justify_start())
            .on_mouse_move(cx.listener(Self::update_height_resize))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.finish_height_resize(cx);
                }),
            )
            .child(
                div()
                    .id("hover-preview-card")
                    .on_hover(cx.listener(|this, hovered, window, cx| {
                        if *hovered {
                            // Activate the hover popup *before* the user's first mouse press so
                            // GPUI's asynchronous `WM_ACTIVATE -> active_status_change -> bounds_changed`
                            // cycle finishes upfront instead of cancelling `TextareaState.selecting`
                            // mid-drag on the very first text selection.
                            if !window.is_window_active() && is_own_process_foreground() {
                                activate_hover_preview_popup();
                            }
                            let text_focus = this.selectable_text.read(cx).focus_handle(cx);
                            if !text_focus.is_focused(window) {
                                window.focus(&text_focus, cx);
                            }
                        } else if !is_left_mouse_button_down()
                            && this.resizing_height.is_none()
                            && is_cursor_over_own_window() == Some(true)
                        {
                            restore_main_window_focus_from_hover_preview();
                        }
                        if this.pointer_inside != *hovered {
                            this.pointer_inside = *hovered;
                            cx.notify();
                        }
                    }))
                    .relative()
                    .left(px(slide_x))
                    .w(px(geom.card_w))
                    .h(px(geom.card_h))
                    .opacity(cur_opacity)
                    .rounded(px(HOVER_CARD_RADIUS))
                    .bg(glass.popover_bg)
                    .border(px(1.25))
                    .border_color(glass.popover_border)
                    .shadow(glass.popover_glass_shadow())
                    .child(
                        div()
                            .size_full()
                            .rounded(px(inner_radius))
                            .overflow_hidden()
                            .child(interior),
                    ),
            )
    }
}
