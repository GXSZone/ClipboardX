//! General preferences section covering global hotkeys, activation trigger mode,
//! popup position strategy, focus-blur capsule behavior, pin stickers, and desktop toggles.

use std::rc::Rc;

use cbx_model::{
    AppConfig, CapabilityState, CapsuleExpandTrigger, HotkeyTriggerMode, PasteActionMode,
    WindowBlurBehavior, WindowPopupPosition,
};
use cbx_ui_primitives::{ThemePalette, mono_font_family, was_blind_drag_consumed};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, FontWeight, SharedString, Window, div, px};

use crate::platform_bridge::primary_shortcut_modifier_label;
use crate::runtime::HotkeySlot;

use super::SettingsView;
use super::shared::{
    clean_segment_bar, clean_toggle_row, clean_toggle_row_stateful, section_header, soft_group,
};

const PIN_OPACITY_PRESETS: &[u8] = &[100, 90, 80];

impl SettingsView {
    /// Renders General, Hotkeys, Popup Position, Pin Sticker, and Behavior settings.
    pub(super) fn render_general(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_blur = Rc::clone(&self.runtime);
        let rt_cap_trig = Rc::clone(&self.runtime);
        let rt_trig = Rc::clone(&self.runtime);

        div()
            .flex()
            .flex_col()
            .gap(px(11.0))
            .child(self.render_hotkeys_header(palette, cx))
            .child(self.render_hotkeys_group(cfg, palette, cx))
            .child(section_header(
                &crate::t!("settings.general.hotkey_mode"),
                None,
                palette,
            ))
            .child(clean_segment_bar(
                palette.bg_code,
                vec![
                    (
                        crate::t!("settings.general.mode_hybrid").into_owned(),
                        cfg.hotkey_trigger_mode == HotkeyTriggerMode::SmartHybrid,
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_trig);
                            move |_, _, _, cx| {
                                rt.update_config(|c| {
                                    c.hotkey_trigger_mode = HotkeyTriggerMode::SmartHybrid
                                });
                                cx.notify();
                            }
                        })),
                    ),
                    (
                        crate::t!("settings.general.mode_toggle").into_owned(),
                        cfg.hotkey_trigger_mode == HotkeyTriggerMode::Toggle,
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_trig);
                            move |_, _, _, cx| {
                                rt.update_config(|c| {
                                    c.hotkey_trigger_mode = HotkeyTriggerMode::Toggle
                                });
                                cx.notify();
                            }
                        })),
                    ),
                    (
                        crate::t!("settings.general.mode_hold").into_owned(),
                        cfg.hotkey_trigger_mode == HotkeyTriggerMode::HoldToPeek,
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_trig.update_config(|c| {
                                c.hotkey_trigger_mode = HotkeyTriggerMode::HoldToPeek
                            });
                            cx.notify();
                        })),
                    ),
                ],
                palette,
            ))
            .child(section_header(
                &crate::t!("settings.general.popup_position"),
                Some(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .text_color(palette.text_muted)
                        .child(crate::t!("settings.general.popup_position_hint").into_owned())
                        .into_any_element(),
                ),
                palette,
            ))
            .child(self.render_popup_position_cards(cfg, palette, cx))
            .child(section_header(
                &crate::t!("settings.general.blur_behavior"),
                None,
                palette,
            ))
            .child(clean_segment_bar(
                palette.bg_code,
                vec![
                    (
                        crate::t!("settings.general.blur_capsule").into_owned(),
                        cfg.blur_behavior == WindowBlurBehavior::DockRightCapsule,
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_blur);
                            move |_, _, _, cx| {
                                rt.update_config(|c| {
                                    c.blur_behavior = WindowBlurBehavior::DockRightCapsule
                                });
                                cx.notify();
                            }
                        })),
                    ),
                    (
                        crate::t!("settings.general.blur_auto_hide").into_owned(),
                        cfg.blur_behavior == WindowBlurBehavior::AutoHide,
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_blur
                                .update_config(|c| c.blur_behavior = WindowBlurBehavior::AutoHide);
                            cx.notify();
                        })),
                    ),
                ],
                palette,
            ))
            .when(
                cfg.blur_behavior == WindowBlurBehavior::DockRightCapsule,
                |el| {
                    el.child(section_header(
                        &crate::t!("settings.general.capsule_trigger"),
                        None,
                        palette,
                    ))
                    .child(clean_segment_bar(
                        palette.bg_code,
                        vec![
                            (
                                crate::t!("settings.general.capsule_trigger_hover").into_owned(),
                                cfg.capsule_expand_trigger == CapsuleExpandTrigger::Hover,
                                Rc::new(cx.listener({
                                    let rt = Rc::clone(&rt_cap_trig);
                                    move |_, _, _, cx| {
                                        rt.update_config(|c| {
                                            c.capsule_expand_trigger = CapsuleExpandTrigger::Hover
                                        });
                                        cx.notify();
                                    }
                                })),
                            ),
                            (
                                crate::t!("settings.general.capsule_trigger_click").into_owned(),
                                cfg.capsule_expand_trigger == CapsuleExpandTrigger::Click,
                                Rc::new(cx.listener(move |_, _, _, cx| {
                                    rt_cap_trig.update_config(|c| {
                                        c.capsule_expand_trigger = CapsuleExpandTrigger::Click
                                    });
                                    cx.notify();
                                })),
                            ),
                        ],
                        palette,
                    ))
                },
            )
            .child(section_header(
                &crate::t!("settings.general.pin_sticker_title"),
                Some(
                    div()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(palette.bg_elevated)
                        .font_family(mono_font_family())
                        .text_size(px(9.5))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary)
                        .child(format!("{} + T", primary_shortcut_modifier_label()))
                        .into_any_element(),
                ),
                palette,
            ))
            .child(self.render_pin_sticker_group(cfg, palette, cx))
            .child(self.render_behavior_toggles_group(cfg, palette, cx))
            .into_any_element()
    }

    fn render_hotkeys_header(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_reset_hk = Rc::clone(&self.runtime);
        let hotkey_usable = self.cached_capabilities.global_hotkey_state().is_usable();
        section_header(
            &crate::t!("settings.general.title"),
            hotkey_usable.then(|| {
                div()
                    .id("settings-reset-hotkeys")
                    .cursor_pointer()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .hover(|s| s.text_color(palette.accent_blue))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.stop_hotkey_recording();
                            this.hotkey_error = rt_reset_hk.reset_default_hotkeys().err();
                            cx.notify();
                        }
                    }))
                    .child(crate::t!("settings.general.reset_hotkeys").into_owned())
                    .into_any_element()
            }),
            palette,
        )
    }

    fn render_hotkeys_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let hotkey_state = self.cached_capabilities.global_hotkey_state();
        let disabled = !hotkey_state.is_usable();
        let runtime_issue = self.runtime.last_hotkey_issue();

        soft_group(10.0, 14.0, 8.0, palette)
            .child(interactive_hotkey_row(
                "hotkey-row-toggle",
                &crate::t!("settings.general.hotkeys_toggle"),
                &cfg.toggle_hotkey,
                self.recording_hotkey == Some(HotkeySlot::Toggle),
                disabled,
                palette,
                cx.listener(move |this, _, window, cx| {
                    if !disabled {
                        this.begin_hotkey_recording(HotkeySlot::Toggle, window, cx);
                    }
                }),
            ))
            .child(interactive_hotkey_row(
                "hotkey-row-compact",
                &crate::t!("settings.general.hotkeys_compact"),
                &cfg.compact_hotkey,
                self.recording_hotkey == Some(HotkeySlot::Compact),
                disabled,
                palette,
                cx.listener(move |this, _, window, cx| {
                    if !disabled {
                        this.begin_hotkey_recording(HotkeySlot::Compact, window, cx);
                    }
                }),
            ))
            .child(interactive_hotkey_row(
                "hotkey-row-pause",
                &crate::t!("settings.general.hotkeys_pause"),
                &cfg.pause_hotkey,
                self.recording_hotkey == Some(HotkeySlot::Pause),
                disabled,
                palette,
                cx.listener(move |this, _, window, cx| {
                    if !disabled {
                        this.begin_hotkey_recording(HotkeySlot::Pause, window, cx);
                    }
                }),
            ))
            .when_some(self.hotkey_error.clone(), |el, err| {
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(palette.accent_red)
                        .child(err),
                )
            })
            .when_some(
                runtime_issue.filter(|_| self.hotkey_error.is_none() && !disabled),
                |el, issue| {
                    el.child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.5))
                            .text_color(palette.accent_amber)
                            .child(issue),
                    )
                },
            )
            .when(self.runtime.is_hotkey_hook_active(), |el| {
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(palette.text_muted)
                        .child(
                            crate::t!("settings.general.hotkey_system_hook_active").into_owned(),
                        ),
                )
            })
            .when(hotkey_state == CapabilityState::Degraded, |el| {
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.5))
                        .text_color(palette.accent_amber)
                        .child(crate::t!("settings.general.wayland_portal_hint").into_owned()),
                )
            })
            .when(hotkey_state == CapabilityState::Unsupported, |el| {
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.5))
                        .text_color(palette.accent_amber)
                        .child(crate::t!("settings.general.wayland_toggle_hint").into_owned()),
                )
            })
            .into_any_element()
    }

    fn render_popup_position_cards(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(7.0))
            .children(WindowPopupPosition::ALL.chunks(2).map(|row| {
                div().w_full().flex().items_stretch().gap(px(7.0)).children(
                    row.iter().copied().map(|pos| {
                        let active = cfg.popup_position == pos;
                        let rt_pos = Rc::clone(&self.runtime);
                        div()
                            .id(SharedString::from(format!("popup-pos-{}", pos.i18n_key())))
                            .cursor_pointer()
                            .flex_1()
                            .min_w_0()
                            .rounded(px(9.0))
                            .bg(if active {
                                palette.bg_selected
                            } else {
                                palette.bg_window
                            })
                            .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                            .px(px(10.0))
                            .py(px(8.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    rt_pos.update_config(|c| c.popup_position = pos);
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .line_height(px(14.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if active {
                                                palette.accent_blue
                                            } else {
                                                palette.text_primary
                                            })
                                            .child(crate::t!(pos.i18n_key()).into_owned()),
                                    )
                                    .child(
                                        div().size(px(6.5)).flex_shrink_0().rounded(px(99.0)).bg(
                                            if active {
                                                palette.accent_blue
                                            } else {
                                                palette.bg_elevated
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(if active {
                                        palette.text_secondary
                                    } else {
                                        palette.text_muted
                                    })
                                    .child(
                                        if pos == WindowPopupPosition::FollowCaret
                                            && !self
                                                .cached_capabilities
                                                .foreground_caret_state()
                                                .is_supported()
                                        {
                                            crate::t!(
                                                "settings.general.popup_pos_caret_fallback_sub"
                                            )
                                            .into_owned()
                                        } else {
                                            crate::t!(pos.desc_i18n_key()).into_owned()
                                        },
                                    ),
                            )
                    }),
                )
            }))
            .into_any_element()
    }

    fn render_pin_sticker_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(10.0, 14.0, 10.0, palette)
            .child(clean_toggle_row(
                "toggle-pin-dblclick",
                &crate::t!("settings.general.pin_dblclick_close"),
                &crate::t!("settings.general.pin_dblclick_close_sub"),
                cfg.pin_double_click_close,
                palette,
                cx.listener({
                    let rt = Rc::clone(&self.runtime);
                    move |_, _, _, cx| {
                        rt.update_config(|c| {
                            c.pin_double_click_close = !c.pin_double_click_close;
                        });
                        cx.notify();
                    }
                }),
            ))
            .child(clean_toggle_row(
                "toggle-pin-hide-panel",
                &crate::t!("settings.general.pin_hide_panel"),
                &crate::t!("settings.general.pin_hide_panel_sub"),
                cfg.pin_hide_panel_after_pin,
                palette,
                cx.listener({
                    let rt = Rc::clone(&self.runtime);
                    move |_, _, _, cx| {
                        rt.update_config(|c| {
                            c.pin_hide_panel_after_pin = !c.pin_hide_panel_after_pin;
                        });
                        cx.notify();
                    }
                }),
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(
                                        crate::t!("settings.general.pin_default_opacity")
                                            .into_owned(),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(palette.text_muted)
                                    .child(
                                        crate::t!("settings.general.pin_default_opacity_sub")
                                            .into_owned(),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .children(PIN_OPACITY_PRESETS.iter().copied().map(|pct| {
                                let sel = cfg.pin_default_opacity_percent == pct;
                                let rt = Rc::clone(&self.runtime);
                                div()
                                    .id(SharedString::from(format!("pin-opacity-{pct}")))
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(if sel {
                                        palette.accent_blue_soft
                                    } else {
                                        palette.bg_elevated
                                    })
                                    .hover(|s| if sel { s } else { s.bg(palette.bg_hover) })
                                    .font_family(mono_font_family())
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(if sel {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if sel {
                                        palette.accent_blue
                                    } else {
                                        palette.text_secondary
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        if !was_blind_drag_consumed() {
                                            rt.update_config(|c| {
                                                c.pin_default_opacity_percent = pct;
                                            });
                                            cx.notify();
                                        }
                                    }))
                                    .child(format!("{pct}%"))
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_behavior_toggles_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_edge_snap = Rc::clone(&self.runtime);
        let rt_paste = Rc::clone(&self.runtime);
        let rt_paste_plain = Rc::clone(&self.runtime);
        let rt_tray_icon = Rc::clone(&self.runtime);
        let rt_hide_fullscreen = Rc::clone(&self.runtime);
        let rt_move_top = Rc::clone(&self.runtime);
        let rt_startup = Rc::clone(&self.runtime);
        let rt_remember = Rc::clone(&self.runtime);
        let rt_smooth = Rc::clone(&self.runtime);
        let rt_hide_fav = Rc::clone(&self.runtime);

        let auto_paste_state = self.cached_capabilities.auto_paste_state();
        let auto_paste_supported = auto_paste_state.is_supported();
        let auto_paste_sub = match auto_paste_state {
            CapabilityState::Supported => crate::t!("settings.general.paste_auto_sub"),
            CapabilityState::Degraded => crate::t!("settings.general.paste_auto_degraded_sub"),
            CapabilityState::Unsupported => {
                crate::t!("settings.general.paste_auto_unsupported_sub")
            }
        };

        soft_group(10.0, 14.0, 10.0, palette)
            .child(clean_toggle_row(
                "toggle-edge-snap",
                &crate::t!("settings.general.auto_edge_snap"),
                &crate::t!("settings.general.auto_edge_snap_sub"),
                cfg.auto_edge_snap,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_edge_snap.update_config(|c| c.auto_edge_snap = !c.auto_edge_snap);
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row_stateful(
                "toggle-paste-auto",
                &crate::t!("settings.general.paste_auto"),
                &auto_paste_sub,
                auto_paste_supported && cfg.paste_mode == PasteActionMode::AutoPaste,
                !auto_paste_supported,
                palette,
                cx.listener(move |_, _, _, cx| {
                    if !auto_paste_supported {
                        return;
                    }
                    rt_paste.update_config(|c| {
                        c.paste_mode = if c.paste_mode == PasteActionMode::AutoPaste {
                            PasteActionMode::CopyOnly
                        } else {
                            PasteActionMode::AutoPaste
                        };
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-paste-plain-default",
                &crate::t!("settings.general.paste_plain_default"),
                &crate::t!("settings.general.paste_plain_default_sub"),
                cfg.paste_plain_text_by_default,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_paste_plain.update_config(|c| {
                        c.paste_plain_text_by_default = !c.paste_plain_text_by_default;
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-show-tray-icon",
                &crate::t!("settings.general.show_tray_icon"),
                &crate::t!("settings.general.show_tray_icon_sub"),
                cfg.show_tray_icon,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_tray_icon.update_config(|c| {
                        c.show_tray_icon = !c.show_tray_icon;
                    });
                    cx.notify();
                }),
            ))
            .when(!cfg.show_tray_icon, |el| {
                el.child(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .text_color(palette.accent_amber)
                        .child(
                            crate::t!(
                                "settings.general.show_tray_hidden_hint",
                                hotkey = cfg.toggle_hotkey.as_str()
                            )
                            .into_owned(),
                        ),
                )
            })
            .child(clean_toggle_row(
                "toggle-hide-capsule-fullscreen",
                &crate::t!("settings.general.hide_capsule_fullscreen"),
                &crate::t!("settings.general.hide_capsule_fullscreen_sub"),
                cfg.hide_capsule_in_fullscreen,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_hide_fullscreen.update_config(|c| {
                        c.hide_capsule_in_fullscreen = !c.hide_capsule_in_fullscreen;
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-move-to-top",
                &crate::t!("settings.general.move_to_top_on_use"),
                &crate::t!("settings.general.move_to_top_on_use_sub"),
                cfg.move_to_top_on_use,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_move_top.update_config(|c| c.move_to_top_on_use = !c.move_to_top_on_use);
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-launch-startup",
                &crate::t!("settings.general.launch_startup"),
                &crate::t!("settings.general.launch_startup_sub"),
                cfg.launch_at_startup,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_startup.update_config(|c| c.launch_at_startup = !c.launch_at_startup);
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-remember-compact",
                &crate::t!("settings.general.remember_compact"),
                &crate::t!("settings.general.remember_compact_sub"),
                cfg.remember_compact_mode,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_remember.update_config(|c| {
                        c.remember_compact_mode = !c.remember_compact_mode;
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-smooth-morph",
                &crate::t!("settings.general.smooth_morph"),
                &crate::t!("settings.general.smooth_morph_sub"),
                cfg.smooth_collapse_animation,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_smooth.update_config(|c| {
                        c.smooth_collapse_animation = !c.smooth_collapse_animation;
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-hide-fav-all",
                &crate::t!("settings.general.hide_favorites_in_all"),
                &crate::t!("settings.general.hide_favorites_in_all_sub"),
                cfg.hide_favorites_in_all,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_hide_fav.update_config(|c| {
                        c.hide_favorites_in_all = !c.hide_favorites_in_all;
                    });
                    cx.notify();
                }),
            ))
            .into_any_element()
    }
}

fn interactive_hotkey_row(
    id: &'static str,
    label: &str,
    combo: &str,
    recording: bool,
    disabled: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let pill_text = if recording {
        crate::t!("settings.general.hotkey_press_prompt").into_owned()
    } else {
        format_hotkey_display(combo)
    };
    div()
        .id(id)
        .when(!disabled, |el| el.cursor_pointer())
        .when(disabled, |el| el.opacity(0.55))
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(
            div()
                .text_size(px(12.0))
                .line_height(px(16.0))
                .text_color(if disabled {
                    palette.text_muted
                } else {
                    palette.text_primary
                })
                .child(label.to_owned()),
        )
        .child(
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .bg(if recording {
                    palette.accent_blue_soft
                } else {
                    palette.bg_elevated
                })
                .hover(|s| {
                    if recording || disabled {
                        s
                    } else {
                        s.bg(palette.bg_hover)
                    }
                })
                .font_family(mono_font_family())
                .text_size(px(10.0))
                .line_height(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if recording {
                    palette.accent_blue
                } else if disabled {
                    palette.text_muted
                } else {
                    palette.text_primary
                })
                .child(pill_text),
        )
        .into_any_element()
}

fn format_hotkey_display(combo: &str) -> String {
    combo.replace('+', " + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_display_adds_spacing_around_plus() {
        assert_eq!(format_hotkey_display("Alt+V"), "Alt + V");
        assert_eq!(format_hotkey_display("Ctrl+Shift+P"), "Ctrl + Shift + P");
        assert_eq!(format_hotkey_display("F9"), "F9");
    }

    #[test]
    fn pin_opacity_presets_are_ordered_descending_and_valid() {
        assert_eq!(PIN_OPACITY_PRESETS, &[100, 90, 80]);
    }
}
