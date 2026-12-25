//! Custom borderless GPUI system tray context menu matching ClipboardX's tonal surface tokens.

use std::rc::Rc;
use std::time::Instant;

use cbx_domain::{LayoutSpec, TrayAction};
pub use cbx_shell_fsm::{TRAY_MENU_HEIGHT, TRAY_MENU_WIDTH, tray_menu_scaled_size};
use cbx_ui_primitives::{
    AppIcon, MotionSpec, ThemePalette, app_icon, brand_app_icon, ease_out_expo_cubic, lerp_f32,
    mono_font_family, spx, ui_font_family,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, Focusable, FontWeight, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, Render, Subscription, Window, div, px,
};

use cbx_config::t;
use cbx_ui_core::focus_driver::focus_raw_handle;
use cbx_ui_core::platform_bridge::{ui_weight_bold, window_shadow_margin};
use cbx_ui_core::view_ports::TrayMenuPort;

/// Actions dispatched from the custom GPUI tray context menu to `ShellController`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuCommand {
    Platform(TrayAction),
    IgnoreNextCopy,
}

/// Borderless GPUI tray context menu matching ClipboardX's zero-border rounded aesthetic.
pub struct TrayMenuView {
    runtime: Rc<dyn TrayMenuPort>,
    on_action: Rc<dyn Fn(TrayMenuCommand)>,
    on_dismiss: Rc<dyn Fn()>,
    focus_handle: FocusHandle,
    entrance_started_at: Option<Instant>,
    _activation_sub: Subscription,
}

impl Focusable for TrayMenuView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TrayMenuView {
    pub fn new(
        runtime: Rc<dyn TrayMenuPort>,
        on_action: Rc<dyn Fn(TrayMenuCommand)>,
        on_dismiss: Rc<dyn Fn()>,
        on_activation_change: Rc<dyn Fn()>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_raw_handle(&focus_handle, window, cx);
        let _activation_sub = cx.observe_window_activation(window, move |_, _, _| {
            on_activation_change();
        });

        Self {
            runtime,
            on_action,
            on_dismiss,
            focus_handle,
            entrance_started_at: Some(Instant::now()),
            _activation_sub,
        }
    }

    fn handle_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if ev.keystroke.key.as_str() == "escape" {
            (self.on_dismiss)();
            window.remove_window();
            cx.stop_propagation();
        }
    }

    fn trigger(&self, action: TrayMenuCommand, window: &mut Window) {
        (self.on_action)(action);
        window.remove_window();
    }
    /// Renders the tray menu brand header with the live capture status indicator.
    fn render_tray_menu_header(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
        is_paused: bool,
        ignore_next_armed: bool,
    ) -> AnyElement {
        let status_dot = if is_paused || ignore_next_armed {
            palette.accent_amber
        } else {
            palette.accent_green
        };
        let status_text = if is_paused {
            t!("footer.paused").into_owned()
        } else if ignore_next_armed {
            t!("tray.ignore_next_short").into_owned()
        } else {
            t!("topbar.listening_active").into_owned()
        };
        div()
            .w_full()
            .min_w_0()
            .px(px(spx(ui_scale, 8.0)))
            .pt(px(spx(ui_scale, 4.0)))
            .pb(px(spx(ui_scale, 6.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(ui_scale, 8.0)))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 6.0)))
                    .child(brand_app_icon(spx(ui_scale, 18.0)))
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 11.5)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.text_primary)
                            .child("ClipboardX"),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "tray-menu-status".to_owned())
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(spx(ui_scale, 4.0)))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(spx(ui_scale, 5.5)))
                            .rounded(px(999.0))
                            .bg(status_dot),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 12.0)))
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(status_text),
                    ),
            )
            .into_any_element()
    }
}

impl Render for TrayMenuView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let cfg = self.runtime.snapshot_config();
        let ui_scale = cfg.ui_scale_factor();
        let palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        let is_paused = self.runtime.is_paused();
        let ignore_next_armed = self.runtime.is_ignore_next_copy_armed();

        let p = if let Some(started_at) = self.entrance_started_at {
            let raw = (started_at.elapsed().as_secs_f32() * 1000.0
                / MotionSpec::TRAY_MENU_ENTER_MS)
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
        let offset_y = lerp_f32(spx(ui_scale, MotionSpec::TRAY_MENU_SLIDE_Y), 0.0, p);

        let pause_label = if is_paused {
            t!("tray.resume").into_owned()
        } else {
            t!("tray.pause_manual").into_owned()
        };
        let ignore_next_label = if ignore_next_armed {
            t!("tray.ignore_next_copy_armed").into_owned()
        } else {
            t!("tray.ignore_next_copy").into_owned()
        };
        let show_hide_label = t!("tray.show_hide");
        let settings_label = t!("tray.settings");
        let quit_label = t!("tray.quit");

        let dismiss_left = Rc::clone(&self.on_dismiss);
        let dismiss_right = Rc::clone(&self.on_dismiss);
        div()
            .id("tray-menu-shadow-host")
            .debug_selector(|| "tray-menu-shadow-host".to_owned())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                dismiss_left();
                window.remove_window();
            })
            .on_mouse_down(MouseButton::Right, move |_, window, _| {
                dismiss_right();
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
                    .overflow_hidden()
                    .opacity(p)
                    .font_family(ui_font_family())
                    .rounded(px(spx(ui_scale, LayoutSpec::MODAL_RADIUS)))
                    .bg(palette.bg_window)
                    .shadow(palette.modal_menu_shadows())
                    .p(px(spx(ui_scale, 6.0)))
                    .flex()
                    .flex_col()
                    .gap(px(spx(ui_scale, 2.0)))
                    // Borderless brand and live capture status header
                    .child(self.render_tray_menu_header(
                        ui_scale,
                        &palette,
                        is_paused,
                        ignore_next_armed,
                    ))
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-show",
                            icon: AppIcon::Clipboard,
                            label: show_hide_label.as_ref(),
                            shortcut: Some(cfg.portable.toggle_hotkey.as_str()),
                            icon_color: palette.accent_blue,
                            label_color: palette.text_primary,
                            ui_scale,
                        },
                        &palette,
                        cx.listener(|this, _, window, _| {
                            this.trigger(TrayMenuCommand::Platform(TrayAction::ShowOrHide), window);
                        }),
                    ))
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-pause",
                            icon: AppIcon::Pause,
                            label: &pause_label,
                            shortcut: Some(cfg.portable.pause_hotkey.as_str()),
                            icon_color: if is_paused {
                                palette.accent_amber
                            } else {
                                palette.text_secondary
                            },
                            label_color: if is_paused {
                                palette.accent_amber
                            } else {
                                palette.text_primary
                            },
                            ui_scale,
                        },
                        &palette,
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
                                palette.text_secondary
                            },
                            label_color: if ignore_next_armed {
                                palette.accent_amber
                            } else {
                                palette.text_primary
                            },
                            ui_scale,
                        },
                        &palette,
                        cx.listener(|this, _, window, _| {
                            this.trigger(TrayMenuCommand::IgnoreNextCopy, window);
                        }),
                    ))
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-settings",
                            icon: AppIcon::Settings,
                            label: settings_label.as_ref(),
                            shortcut: None,
                            icon_color: palette.text_secondary,
                            label_color: palette.text_primary,
                            ui_scale,
                        },
                        &palette,
                        cx.listener(|this, _, window, _| {
                            this.trigger(
                                TrayMenuCommand::Platform(TrayAction::OpenSettings),
                                window,
                            );
                        }),
                    ))
                    // Tonal breathing gap separating destructive quit action
                    .child(div().h(px(spx(ui_scale, 4.0))).w_full())
                    .child(tray_menu_row(
                        TrayRowSpec {
                            id: "tray-item-quit",
                            icon: AppIcon::Close,
                            label: quit_label.as_ref(),
                            shortcut: None,
                            icon_color: palette.accent_red,
                            label_color: palette.accent_red,
                            ui_scale,
                        },
                        &palette,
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
    ui_scale: f32,
}

fn tray_menu_row(
    spec: TrayRowSpec<'_>,
    palette: &ThemePalette,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let row_id = spec.id;
    let s = spec.ui_scale;
    div()
        .id(spec.id)
        .debug_selector(move || row_id.to_owned())
        .cursor_pointer()
        .w_full()
        .min_w_0()
        .h(px(spx(s, 30.0)))
        .px(px(spx(s, 8.0)))
        .rounded(px(spx(s, 8.0)))
        .hover(|st| st.bg(palette.bg_hover))
        .on_mouse_down(MouseButton::Left, on_click)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(spx(s, 8.0)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(spx(s, 8.0)))
                .child(div().flex_shrink_0().flex().items_center().child(app_icon(
                    spec.icon,
                    spx(s, 13.0),
                    spec.icon_color,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(spx(s, 11.5)))
                        .line_height(px(spx(s, 15.0)))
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
                    .font_family(mono_font_family())
                    .text_size(px(spx(s, 9.5)))
                    .line_height(px(spx(s, 12.0)))
                    .text_color(palette.text_muted)
                    .child(sc.to_owned()),
            )
        })
        .into_any_element()
}
