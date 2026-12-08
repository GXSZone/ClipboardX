//! Non-activating pooled hover preview popup view supporting click-to-select silent copying,
//! bottom drag-to-resize height persistence, and double-click adaptive height reset.

mod smart_cards;
pub mod spec;
mod view;

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cbx_model::{AppConfig, ClipboardPayload, HoverPopupPlacement};
use cbx_ui_primitives::{
    MotionSpec, ThemePalette, ThemeSignature, ease_out_expo_cubic, lerp_f32, sync_readonly_textarea,
};
use gpui_kit::component::input::TextareaState;
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, Focusable, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render,
    SharedString, Task, Window, div, px,
};

use crate::focus_driver::focus_raw_handle;
use crate::platform_bridge::{
    hover_popup_canvas_size, uses_fixed_hover_popup_canvas, window_shadow_margin,
};
use crate::runtime::AppRuntime;
use crate::shell::effect_executor::{
    schedule_hover_popup_activate, schedule_hover_popup_position,
    schedule_hover_popup_restore_main_focus,
};

use self::spec::extract_hover_selectable_text;
pub use self::spec::{
    HOVER_CARD_GAP, HOVER_CARD_RADIUS, HOVER_IMAGE_CARD_PADDING, HOVER_IMAGE_CARD_RADIUS,
    HOVER_IMAGE_INNER_RADIUS, HOVER_IMG_DEFAULT_HEIGHT, HOVER_IMG_MAX_HEIGHT, HOVER_IMG_MAX_WIDTH,
    HOVER_IMG_MIN_SIDE, HOVER_IMG_MIN_WIDTH, HOVER_POPUP_CANVAS_HEIGHT, HOVER_POPUP_CANVAS_WIDTH,
    HoverCardGeometry, HoverPreviewSpec, compute_hover_image_geometry, compute_spec_geometry,
    compute_spec_geometry_with_height, hover_content_supports_custom_height,
};

/// Borderless smart hover preview window:
/// - Positioned without stealing OS foreground focus so scrubbing list rows keeps search typing active;
/// - Pre-activates on pointer entry while ClipboardX is foreground so drag-to-select highlights cleanly
///   and `Ctrl`/`Cmd+C` copies selected snippets silently without polluting clipboard history;
/// - Supports bottom drag-to-resize height with silent persistence and double-click adaptive reset.
pub struct HoverPreviewPopupView {
    pub(super) runtime: Rc<AppRuntime>,
    pub(super) spec: HoverPreviewSpec,
    pub(super) selectable_text: Entity<TextareaState>,
    hover_op_gen: Rc<Cell<u64>>,
    cached_theme_sig: ThemeSignature,
    cached_palette: ThemePalette,
    entrance_started_at: Option<Instant>,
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
        hover_op_gen: Rc<Cell<u64>>,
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
        // Pre-focus the read-only textarea inside this popup window (in-window logical focus only)
        // so the very first pointer drag selects text immediately.
        let text_focus = selectable_text.read(cx).focus_handle(cx);
        focus_raw_handle(&text_focus, window, cx);
        cx.notify();
        Self {
            runtime,
            spec,
            selectable_text,
            hover_op_gen,
            cached_theme_sig: theme_sig,
            cached_palette: palette,
            entrance_started_at: Some(Instant::now()),
            pointer_inside: false,
            resizing_height: None,
            resize_finished_at: None,
            copied_feedback: None,
            feedback_clear_task: None,
        }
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
        focus_raw_handle(&text_focus, window, cx);
        self.spec = spec;
        self.resizing_height = None;
        self.resize_finished_at = None;
        self.copied_feedback = None;
        self.feedback_clear_task = None;
        if animate_entrance {
            self.entrance_started_at = Some(Instant::now());
        } else {
            self.entrance_started_at = None;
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

    /// Returns `true` while actively dragging the bottom height handle or during a brief
    /// post-release grace window so overshooting past max height never dismisses the card.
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

    /// Polls global screen cursor and left-button state while resizing so dragging beyond the
    /// card's bottom edge clamps cleanly and commits on release anywhere on screen.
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
        if let Some(cur_y) = self.runtime.platform.display.cursor_screen_y() {
            self.apply_height_resize_screen_y(cur_y, window, cx);
        }
        true
    }

    fn sync_popup_hitbox(&self, window: &Window, cx: &mut Context<'_, Self>) {
        let scale = window.scale_factor().max(0.5);
        let geom = self.spec.geometry;
        let (canvas_w, canvas_h) = hover_popup_canvas_size(
            geom.card_w,
            geom.card_h,
            HOVER_POPUP_CANVAS_WIDTH,
            HOVER_POPUP_CANVAS_HEIGHT,
        );
        let placement = HoverPopupPlacement {
            phys_canvas_w: (canvas_w * scale).round() as i32,
            phys_canvas_h: (canvas_h * scale).round() as i32,
            phys_card_w: (geom.card_w * scale).round() as i32,
            phys_card_h: (geom.card_h * scale).round() as i32,
            phys_card_radius: (geom.card_radius * scale).round() as i32,
            phys_shadow_margin: (window_shadow_margin() * scale).round() as i32,
            phys_row_center_y: self.spec.anchor_row_center_y,
            gap_phys: (HOVER_CARD_GAP * scale).round() as i32,
        };
        schedule_hover_popup_position(&self.hover_op_gen, placement, cx);
    }

    pub(super) fn start_height_resize(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        cx.stop_propagation();
        if ev.click_count >= 2 {
            // Double-click resets custom height back to content-adaptive sizing.
            self.resizing_height = None;
            self.resize_finished_at = Some(Instant::now());
            self.runtime.persist_hover_preview_height(None);
            self.spec.geometry = compute_spec_geometry(&self.spec.content);
            self.sync_popup_hitbox(window, cx);
            cx.notify();
            return;
        }
        let start_y = self
            .runtime
            .platform
            .display
            .cursor_screen_y()
            .unwrap_or_else(|| f32::from(ev.position.y).round() as i32);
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
            self.spec.geometry =
                compute_spec_geometry_with_height(&self.spec.content, Some(next_h));
            self.sync_popup_hitbox(window, cx);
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
        let cur_y = self
            .runtime
            .platform
            .display
            .cursor_screen_y()
            .unwrap_or_else(|| f32::from(ev.position.y).round() as i32);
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
        let _ = self.runtime.platform.write_clipboard(&payload);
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
        let palette = self.cached_palette.clone();
        let geom = self.spec.geometry;
        let copied_key = self.active_copied_key();

        let p = if let Some(started_at) = self.entrance_started_at {
            let raw = (started_at.elapsed().as_secs_f32() * 1000.0
                / MotionSpec::IMAGE_HOVER_ENTER_MS)
                .clamp(0.0, 1.0);
            if raw < 1.0 {
                window.request_animation_frame();
                ease_out_expo_cubic(raw)
            } else {
                self.entrance_started_at = None;
                1.0
            }
        } else {
            1.0
        };

        let fixed_canvas = uses_fixed_hover_popup_canvas();
        let on_left = self.spec.opened_on_left;
        let slide_from = if on_left {
            MotionSpec::IMAGE_HOVER_SLIDE_X
        } else {
            -MotionSpec::IMAGE_HOVER_SLIDE_X
        };
        // Offset horizontally only inside a fixed oversized canvas so fit-to-card native-shadow
        // windows never clip against tight OS layer boundaries.
        let slide_x = if fixed_canvas {
            lerp_f32(slide_from, 0.0, p)
        } else {
            0.0
        };
        let cur_opacity = lerp_f32(0.72, 1.0, p);
        let interior = self.render_card_interior(copied_key.as_deref(), &palette, cx);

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
                        let platform = &this.runtime.platform;
                        if *hovered {
                            if !window.is_window_active()
                                && platform.window_focus.is_own_process_foreground()
                            {
                                schedule_hover_popup_activate(&this.hover_op_gen, cx);
                            }
                            let text_focus = this.selectable_text.read(cx).focus_handle(cx);
                            if !text_focus.is_focused(window) {
                                focus_raw_handle(&text_focus, window, cx);
                            }
                        } else if !platform.input.is_left_mouse_button_down()
                            && this.resizing_height.is_none()
                            && platform.window_focus.is_cursor_over_main_window() == Some(true)
                        {
                            schedule_hover_popup_restore_main_focus(&this.hover_op_gen, cx);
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
                    .rounded(px(geom.card_radius))
                    .bg(palette.bg_window)
                    .when(fixed_canvas, |d| d.shadow(palette.popover_shadows()))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(geom.card_radius))
                            .overflow_hidden()
                            .child(interior),
                    ),
            )
    }
}
