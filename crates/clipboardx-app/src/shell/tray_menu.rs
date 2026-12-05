use std::rc::Rc;
use std::time::Instant;

use clipboardx_model::LayoutSpec;
use clipboardx_platform::TrayAction;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, Focusable, FontWeight, Hsla, KeyDownEvent, MouseButton,
    Render, Window, div, px,
};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon, brand_app_icon};
use crate::shell::spring::{SpringConfig, SpringState};
use crate::shell::window_shadow_margin;
use crate::state::AppRuntime;
use crate::theme::{
    GlassTokens, MotionSpec, ThemePalette, lerp_f32, mono_font_family, ui_font_family,
    ui_weight_bold,
};

/// Visual logical dimensions of the Liquid Glass v2 GPUI tray context menu.
pub const TRAY_MENU_WIDTH: f32 = 216.0;
pub const TRAY_MENU_HEIGHT: f32 = 214.0;

/// Actions dispatched from the custom GPUI tray context menu to `ShellController`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuCommand {
    Platform(TrayAction),
    IgnoreNextCopy,
}

/// Liquid Glass v2 GPUI tray context menu (`r = 18px` popover card + `r = 999px` pill rows).
pub struct TrayMenuView {
    runtime: Rc<AppRuntime>,
    on_action: Rc<dyn Fn(TrayMenuCommand)>,
    focus_handle: FocusHandle,
    entrance_spring: Option<(SpringState, Instant)>,
    entrance_frame_scheduled: bool,
}

impl Focusable for TrayMenuView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TrayMenuView {
    pub fn new(
        runtime: Rc<AppRuntime>,
        on_action: Rc<dyn Fn(TrayMenuCommand)>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let animate = runtime.snapshot_config().smooth_collapse_animation;

        Self {
            runtime,
            on_action,
            focus_handle,
            entrance_spring: animate.then(|| {
                (
                    SpringState::new(0.0, 1.0, SpringConfig::popover_bounce()),
                    Instant::now(),
                )
            }),
            entrance_frame_scheduled: false,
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

    fn handle_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if ev.keystroke.key.as_str() == "escape" {
            window.remove_window();
            cx.stop_propagation();
        }
    }

    fn trigger(&self, action: TrayMenuCommand, window: &mut Window) {
        (self.on_action)(action);
        window.remove_window();
    }
}

impl Render for TrayMenuView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let cfg = self.runtime.snapshot_config();
        let palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        let glass = palette.glass_for_config(&cfg);
        let is_paused = self.runtime.is_paused();
        let ignore_next_armed = self.runtime.is_ignore_next_copy_armed();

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
        let offset_y = lerp_f32(MotionSpec::TRAY_MENU_SLIDE_Y, 0.0, p).clamp(-2.5, 6.0);
        let card_opacity = lerp_f32(0.78, 1.0, p.clamp(0.0, 1.0));

        let pause_label = if is_paused {
            t!("tray.resume").to_string()
        } else {
            t!("tray.pause_manual").to_string()
        };
        let ignore_next_label = if ignore_next_armed {
            t!("tray.ignore_next_copy_armed").to_string()
        } else {
            t!("tray.ignore_next_copy").to_string()
        };
        let is_amber_state = is_paused || ignore_next_armed;
        let status_dot = if is_amber_state {
            palette.accent_amber
        } else {
            glass.status_green_dot
        };
        let status_bg = if is_amber_state {
            palette.accent_amber_soft
        } else {
            glass.status_green_bg
        };
        let status_fg = if is_amber_state {
            palette.accent_amber
        } else {
            glass.status_green_text
        };
        let status_text = if is_paused {
            t!("footer.paused").to_string()
        } else if ignore_next_armed {
            t!("tray.ignore_next_short").to_string()
        } else {
            t!("footer.encrypted_local").to_string()
        };

        div()
            .id("tray-menu-shadow-host")
            .debug_selector(|| "tray-menu-shadow-host".to_owned())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.remove_window();
            })
            .on_mouse_down(MouseButton::Right, |_, window, _| {
                window.remove_window();
            })
            .size_full()
            .p(px(window_shadow_margin()))
            .bg(gpui_kit::transparent_black())
            .child(
                div()
                    .id("tray-menu-card")
                    .debug_selector(|| "tray-menu-card".to_owned())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .relative()
                    .top(px(offset_y))
                    .size_full()
                    .opacity(card_opacity)
                    .font_family(ui_font_family())
                    .rounded(px(LayoutSpec::POPOVER_RADIUS))
                    .bg(glass.popover_bg)
                    .border(px(1.25))
                    .border_color(glass.popover_border)
                    .shadow(glass.popover_glass_shadow())
                    .p(px(7.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    // Non-button brand + live status header preserving `(16, 10)` safe header zone.
                    .child(
                        div()
                            .w_full()
                            .px(px(8.0))
                            .pt(px(3.0))
                            .pb(px(5.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(brand_app_icon(18.0))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .line_height(px(14.0))
                                            .font_weight(ui_weight_bold())
                                            .text_color(glass.text_strong)
                                            .child("ClipboardX"),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(6.5))
                                    .py(px(2.0))
                                    .rounded(px(999.0))
                                    .bg(status_bg)
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(div().size(px(5.0)).rounded(px(999.0)).bg(status_dot))
                                    .child(
                                        div()
                                            .text_size(px(9.0))
                                            .line_height(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(status_fg)
                                            .child(status_text),
                                    ),
                            ),
                    )
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-show",
                            icon: AppIcon::Clipboard,
                            label: &t!("tray.show_hide"),
                            shortcut: Some(cfg.toggle_hotkey.as_str()),
                            icon_color: glass.accent_primary,
                            label_color: glass.text_strong,
                        },
                        &glass,
                        cx.listener(|this, _, window, _| {
                            this.trigger(TrayMenuCommand::Platform(TrayAction::ShowOrHide), window);
                        }),
                    ))
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-pause",
                            icon: AppIcon::Pause,
                            label: &pause_label,
                            shortcut: Some(cfg.pause_hotkey.as_str()),
                            icon_color: if is_paused {
                                palette.accent_amber
                            } else {
                                glass.text_secondary
                            },
                            label_color: if is_paused {
                                palette.accent_amber
                            } else {
                                glass.text_strong
                            },
                        },
                        &glass,
                        cx.listener(|this, _, window, _| {
                            this.trigger(
                                TrayMenuCommand::Platform(TrayAction::TogglePause),
                                window,
                            );
                        }),
                    ))
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-ignore-next",
                            icon: AppIcon::Key,
                            label: &ignore_next_label,
                            shortcut: None,
                            icon_color: if ignore_next_armed {
                                palette.accent_amber
                            } else {
                                glass.text_secondary
                            },
                            label_color: if ignore_next_armed {
                                palette.accent_amber
                            } else {
                                glass.text_strong
                            },
                        },
                        &glass,
                        cx.listener(|this, _, window, _| {
                            this.trigger(TrayMenuCommand::IgnoreNextCopy, window);
                        }),
                    ))
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-settings",
                            icon: AppIcon::Settings,
                            label: &t!("tray.settings"),
                            shortcut: None,
                            icon_color: glass.text_secondary,
                            label_color: glass.text_strong,
                        },
                        &glass,
                        cx.listener(|this, _, window, _| {
                            this.trigger(
                                TrayMenuCommand::Platform(TrayAction::OpenSettings),
                                window,
                            );
                        }),
                    ))
                    .child(div().mx(px(8.0)).my(px(2.0)).h(px(1.0)).bg(glass.divider))
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-quit",
                            icon: AppIcon::Close,
                            label: &t!("tray.quit"),
                            shortcut: None,
                            icon_color: glass.danger_text,
                            label_color: glass.danger_text,
                        },
                        &glass,
                        cx.listener(|this, _, window, _| {
                            this.trigger(TrayMenuCommand::Platform(TrayAction::Quit), window);
                        }),
                    )),
            )
    }
}

struct TrayRowSpec<'a> {
    id: &'static str,
    icon: AppIcon,
    label: &'a str,
    shortcut: Option<&'a str>,
    icon_color: Hsla,
    label_color: Hsla,
}

fn tray_menu_row(
    spec: TrayRowSpec<'_>,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let row_id = spec.id;
    let hover_bg = if spec.id == "tray-menu-quit" {
        glass.danger_hover_bg
    } else {
        glass.menu_hover_bg
    };
    div()
        .id(spec.id)
        .debug_selector(move || row_id.to_owned())
        .cursor_pointer()
        .w_full()
        .h(px(29.0))
        .px(px(9.0))
        .rounded(px(999.0))
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, on_click)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .min_w_0()
                .child(app_icon(spec.icon, 13.0, spec.icon_color))
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(15.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(spec.label_color)
                        .truncate()
                        .child(spec.label.to_owned()),
                ),
        )
        .when_some(spec.shortcut, |el, sc| {
            el.child(
                div()
                    .flex_shrink_0()
                    .px(px(6.0))
                    .py(px(1.5))
                    .rounded(px(999.0))
                    .bg(glass.keycap_bg)
                    .border(px(0.75))
                    .border_color(glass.keycap_border)
                    .font_family(mono_font_family())
                    .text_size(px(9.0))
                    .line_height(px(11.0))
                    .text_color(glass.text_muted)
                    .child(sc.to_owned()),
            )
        })
        .into_any_element()
}
