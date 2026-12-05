use std::rc::Rc;

use clipboardx_model::{
    AppConfig, CapsuleExpandTrigger, HotkeyTriggerMode, PasteActionMode, WindowBlurBehavior,
    WindowPopupPosition,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, FontWeight, MouseButton, SharedString, Window, div, px};
use rust_i18n::t;

use crate::icons::{reset_blind_drag_click_guard, was_blind_drag_consumed};
use crate::state::HotkeySlot;
use crate::theme::{GlassTokens, ThemePalette};

use super::SettingsView;
use super::shared::{
    RadioCardProps, SegmentClickHandler, SlidingSegmentSpec, clean_toggle_row, divided_card,
    keycap_pill, radio_card, section_header, sliding_segment_bar, uniform_track_slot_widths,
};

pub(super) const PIN_OPACITY_PRESETS: &[u8] = &[100, 90, 80];
pub(super) const PIN_OPACITY_SLOT_WIDTHS: [f32; 3] = [44.0, 40.0, 40.0];
pub(super) const CAPSULE_LEAVE_DELAY_OPTIONS: &[(u64, &str)] = &[
    (0, "settings.general.capsule_leave_delay_immediate"),
    (300, "settings.general.capsule_leave_delay_300ms"),
    (650, "settings.general.capsule_leave_delay_650ms"),
    (1000, "settings.general.capsule_leave_delay_1000ms"),
    (2000, "settings.general.capsule_leave_delay_2000ms"),
];

impl SettingsView {
    /// Renders General, Hotkeys, Popup Position, Pin Sticker, and Behavior settings.
    pub(super) fn render_general(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        glass: &GlassTokens,
        content_inner_w: f32,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_blur = Rc::clone(&self.runtime);
        let rt_cap_trig = Rc::clone(&self.runtime);
        let rt_trig = Rc::clone(&self.runtime);

        let full_w2 = uniform_track_slot_widths(content_inner_w, 2, 2.5, 2.0);
        let full_w3 = uniform_track_slot_widths(content_inner_w, 3, 2.5, 2.0);
        let full_w5 = uniform_track_slot_widths(content_inner_w, 5, 2.5, 2.0);
        let leave_delay_ms = cfg.normalized_capsule_leave_collapse_delay_ms();
        let leave_delay_idx = CAPSULE_LEAVE_DELAY_OPTIONS
            .iter()
            .position(|&(ms, _)| ms == leave_delay_ms);
        let hotkey_mode_idx = match cfg.hotkey_trigger_mode {
            HotkeyTriggerMode::SmartHybrid => 0,
            HotkeyTriggerMode::Toggle => 1,
            HotkeyTriggerMode::HoldToPeek => 2,
        };
        let blur_idx = usize::from(cfg.blur_behavior == WindowBlurBehavior::AutoHide);
        let cap_trig_idx = usize::from(cfg.capsule_expand_trigger == CapsuleExpandTrigger::Click);

        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(section_header(
                &t!("settings.general.hotkeys_section"),
                None,
                glass,
            ))
            .child(self.render_hotkeys_group(cfg, palette, glass, cx))
            .child(section_header(
                &t!("settings.general.hotkey_mode"),
                None,
                glass,
            ))
            .child(sliding_segment_bar(
                SlidingSegmentSpec {
                    id_prefix: "hotkey-mode",
                    slot_widths: &full_w3,
                    track_height: 29.0,
                    pad_x: 2.5,
                    pad_y: 2.0,
                    slot_gap: 2.0,
                    font_px: 10.5,
                    monospace: false,
                    active_index: Some(hotkey_mode_idx),
                },
                vec![
                    (
                        t!("settings.general.mode_hybrid").to_string(),
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_trig);
                            move |_, _, _, cx| {
                                rt.update_config(|c| {
                                    c.hotkey_trigger_mode = HotkeyTriggerMode::SmartHybrid
                                });
                                cx.notify();
                            }
                        })) as SegmentClickHandler,
                    ),
                    (
                        t!("settings.general.mode_toggle").to_string(),
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_trig);
                            move |_, _, _, cx| {
                                rt.update_config(|c| {
                                    c.hotkey_trigger_mode = HotkeyTriggerMode::Toggle
                                });
                                cx.notify();
                            }
                        })) as SegmentClickHandler,
                    ),
                    (
                        t!("settings.general.mode_hold").to_string(),
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_trig.update_config(|c| {
                                c.hotkey_trigger_mode = HotkeyTriggerMode::HoldToPeek
                            });
                            cx.notify();
                        })) as SegmentClickHandler,
                    ),
                ],
                &self.hotkey_mode_pill_spring,
                glass,
            ))
            .child(section_header(
                &t!("settings.general.popup_position"),
                Some(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .text_color(glass.text_subtle)
                        .child(t!("settings.general.popup_position_hint").to_string())
                        .into_any_element(),
                ),
                glass,
            ))
            .child(self.render_popup_position_cards(cfg, glass, cx))
            .child(section_header(
                &t!("settings.general.blur_behavior"),
                None,
                glass,
            ))
            .child(sliding_segment_bar(
                SlidingSegmentSpec {
                    id_prefix: "blur-behavior",
                    slot_widths: &full_w2,
                    track_height: 29.0,
                    pad_x: 2.5,
                    pad_y: 2.0,
                    slot_gap: 2.0,
                    font_px: 10.5,
                    monospace: false,
                    active_index: Some(blur_idx),
                },
                vec![
                    (
                        t!("settings.general.blur_capsule").to_string(),
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_blur);
                            move |_, _, _, cx| {
                                rt.update_config(|c| {
                                    c.blur_behavior = WindowBlurBehavior::DockRightCapsule
                                });
                                cx.notify();
                            }
                        })) as SegmentClickHandler,
                    ),
                    (
                        t!("settings.general.blur_auto_hide").to_string(),
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_blur
                                .update_config(|c| c.blur_behavior = WindowBlurBehavior::AutoHide);
                            cx.notify();
                        })) as SegmentClickHandler,
                    ),
                ],
                &self.blur_behavior_pill_spring,
                glass,
            ))
            .when(
                cfg.blur_behavior == WindowBlurBehavior::DockRightCapsule,
                |el| {
                    el.child(section_header(
                        &t!("settings.general.capsule_trigger"),
                        None,
                        glass,
                    ))
                    .child(sliding_segment_bar(
                        SlidingSegmentSpec {
                            id_prefix: "capsule-trigger",
                            slot_widths: &full_w2,
                            track_height: 29.0,
                            pad_x: 2.5,
                            pad_y: 2.0,
                            slot_gap: 2.0,
                            font_px: 10.5,
                            monospace: false,
                            active_index: Some(cap_trig_idx),
                        },
                        vec![
                            (
                                t!("settings.general.capsule_trigger_hover").to_string(),
                                Rc::new(cx.listener({
                                    let rt = Rc::clone(&rt_cap_trig);
                                    move |_, _, _, cx| {
                                        rt.update_config(|c| {
                                            c.capsule_expand_trigger = CapsuleExpandTrigger::Hover
                                        });
                                        cx.notify();
                                    }
                                })) as SegmentClickHandler,
                            ),
                            (
                                t!("settings.general.capsule_trigger_click").to_string(),
                                Rc::new(cx.listener(move |_, _, _, cx| {
                                    rt_cap_trig.update_config(|c| {
                                        c.capsule_expand_trigger = CapsuleExpandTrigger::Click
                                    });
                                    cx.notify();
                                })) as SegmentClickHandler,
                            ),
                        ],
                        &self.capsule_trigger_pill_spring,
                        glass,
                    ))
                    .when(
                        cfg.capsule_expand_trigger == CapsuleExpandTrigger::Hover,
                        |el| {
                            let delay_items: Vec<(String, SegmentClickHandler)> =
                                CAPSULE_LEAVE_DELAY_OPTIONS
                                    .iter()
                                    .map(|&(ms, key)| {
                                        let rt = Rc::clone(&self.runtime);
                                        (
                                            t!(key).to_string(),
                                            Rc::new(cx.listener(move |_, _, _, cx| {
                                                rt.update_config(|c| {
                                                    c.capsule_leave_collapse_delay_ms = ms;
                                                });
                                                cx.notify();
                                            }))
                                                as SegmentClickHandler,
                                        )
                                    })
                                    .collect();
                            el.child(section_header(
                                &t!("settings.general.capsule_leave_delay"),
                                None,
                                glass,
                            ))
                            .child(sliding_segment_bar(
                                SlidingSegmentSpec {
                                    id_prefix: "capsule-leave-delay",
                                    slot_widths: &full_w5,
                                    track_height: 29.0,
                                    pad_x: 2.5,
                                    pad_y: 2.0,
                                    slot_gap: 2.0,
                                    font_px: 10.5,
                                    monospace: false,
                                    active_index: leave_delay_idx,
                                },
                                delay_items,
                                &self.capsule_leave_delay_pill_spring,
                                glass,
                            ))
                        },
                    )
                },
            )
            .child(section_header(
                &t!("settings.general.pin_sticker_title"),
                Some(keycap_pill(
                    format!(
                        "{} + T",
                        crate::shell::policy::primary_shortcut_modifier_label()
                    ),
                    false,
                    glass,
                )),
                glass,
            ))
            .child(self.render_pin_sticker_group(cfg, glass, cx))
            .child(self.render_behavior_toggles_group(cfg, palette, glass, cx))
            .into_any_element()
    }

    fn render_hotkeys_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let mut rows = vec![
            interactive_hotkey_row(
                "hotkey-row-toggle",
                &t!("settings.general.hotkeys_toggle"),
                &cfg.toggle_hotkey,
                self.recording_hotkey == Some(HotkeySlot::Toggle),
                glass,
                cx.listener(|this, _, window, cx| {
                    this.begin_hotkey_recording(HotkeySlot::Toggle, window, cx);
                }),
            ),
            interactive_hotkey_row(
                "hotkey-row-compact",
                &t!("settings.general.hotkeys_compact"),
                &cfg.compact_hotkey,
                self.recording_hotkey == Some(HotkeySlot::Compact),
                glass,
                cx.listener(|this, _, window, cx| {
                    this.begin_hotkey_recording(HotkeySlot::Compact, window, cx);
                }),
            ),
            interactive_hotkey_row(
                "hotkey-row-pause",
                &t!("settings.general.hotkeys_pause"),
                &cfg.pause_hotkey,
                self.recording_hotkey == Some(HotkeySlot::Pause),
                glass,
                cx.listener(|this, _, window, cx| {
                    this.begin_hotkey_recording(HotkeySlot::Pause, window, cx);
                }),
            ),
        ];

        if let Some(err) = self.hotkey_error.clone() {
            rows.push(
                div()
                    .w_full()
                    .px(px(13.0))
                    .py(px(7.0))
                    .text_size(px(10.0))
                    .line_height(px(13.5))
                    .text_color(glass.danger_text)
                    .child(err)
                    .into_any_element(),
            );
        }
        if self.runtime.is_hotkey_hook_active() {
            rows.push(
                div()
                    .w_full()
                    .px(px(13.0))
                    .py(px(7.0))
                    .text_size(px(10.0))
                    .line_height(px(13.5))
                    .text_color(glass.text_muted)
                    .child(t!("settings.general.hotkey_system_hook_active").to_string())
                    .into_any_element(),
            );
        }
        if self.cached_capabilities.requires_wayland_toggle_binding() {
            rows.push(
                div()
                    .w_full()
                    .px(px(13.0))
                    .py(px(7.0))
                    .text_size(px(10.0))
                    .line_height(px(13.5))
                    .text_color(palette.accent_amber)
                    .child(t!("settings.general.wayland_toggle_hint").to_string())
                    .into_any_element(),
            );
        }

        divided_card(rows, glass)
    }

    fn render_popup_position_cards(
        &self,
        cfg: &AppConfig,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(
                WindowPopupPosition::ALL
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|row| {
                        div().w_full().flex().items_stretch().gap(px(8.0)).children(
                            row.iter().copied().map(|pos| {
                                let active = cfg.popup_position == pos;
                                let rt_pos = Rc::clone(&self.runtime);
                                let title = t!(pos.i18n_key()).to_string();
                                let subtitle = t!(pos.desc_i18n_key()).to_string();
                                radio_card(
                                    RadioCardProps {
                                        id: SharedString::from(format!(
                                            "popup-pos-{}",
                                            pos.i18n_key()
                                        )),
                                        title: &title,
                                        subtitle: &subtitle,
                                        active,
                                        disabled: false,
                                    },
                                    glass,
                                    cx.listener(move |_, _, _, cx| {
                                        rt_pos.update_config(|c| c.popup_position = pos);
                                        cx.notify();
                                    }),
                                )
                            }),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_pin_sticker_group(
        &self,
        cfg: &AppConfig,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let active_opacity_idx = PIN_OPACITY_PRESETS
            .iter()
            .position(|&p| p == cfg.pin_default_opacity_percent);
        let opacity_items: Vec<(String, SegmentClickHandler)> = PIN_OPACITY_PRESETS
            .iter()
            .copied()
            .map(|pct| {
                let rt = Rc::clone(&self.runtime);
                (
                    format!("{pct}%"),
                    Rc::new(cx.listener(move |_, _, _, cx| {
                        rt.update_config(|c| {
                            c.pin_default_opacity_percent = pct;
                        });
                        cx.notify();
                    })) as SegmentClickHandler,
                )
            })
            .collect();

        let opacity_row = div()
            .w_full()
            .px(px(13.0))
            .py(px(8.0))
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
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_body)
                            .truncate()
                            .child(t!("settings.general.pin_default_opacity").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .text_color(glass.text_muted)
                            .truncate()
                            .child(t!("settings.general.pin_default_opacity_sub").to_string()),
                    ),
            )
            .child(sliding_segment_bar(
                SlidingSegmentSpec {
                    id_prefix: "pin-opacity",
                    slot_widths: &PIN_OPACITY_SLOT_WIDTHS,
                    track_height: 23.0,
                    pad_x: 2.0,
                    pad_y: 1.5,
                    slot_gap: 2.0,
                    font_px: 10.0,
                    monospace: true,
                    active_index: active_opacity_idx,
                },
                opacity_items,
                &self.pin_opacity_pill_spring,
                glass,
            ))
            .into_any_element();

        divided_card(
            vec![
                clean_toggle_row(
                    "toggle-pin-dblclick",
                    &t!("settings.general.pin_dblclick_close"),
                    &t!("settings.general.pin_dblclick_close_sub"),
                    cfg.pin_double_click_close,
                    self.toggle_motion("toggle-pin-dblclick", cfg.pin_double_click_close),
                    glass,
                    cx.listener({
                        let rt = Rc::clone(&self.runtime);
                        move |this, _, _, cx| {
                            let updated = rt.update_config(|c| {
                                c.pin_double_click_close = !c.pin_double_click_close;
                            });
                            this.trigger_toggle_motion(
                                "toggle-pin-dblclick",
                                updated.pin_double_click_close,
                            );
                            cx.notify();
                        }
                    }),
                ),
                clean_toggle_row(
                    "toggle-pin-hide-panel",
                    &t!("settings.general.pin_hide_panel"),
                    &t!("settings.general.pin_hide_panel_sub"),
                    cfg.pin_hide_panel_after_pin,
                    self.toggle_motion("toggle-pin-hide-panel", cfg.pin_hide_panel_after_pin),
                    glass,
                    cx.listener({
                        let rt = Rc::clone(&self.runtime);
                        move |this, _, _, cx| {
                            let updated = rt.update_config(|c| {
                                c.pin_hide_panel_after_pin = !c.pin_hide_panel_after_pin;
                            });
                            this.trigger_toggle_motion(
                                "toggle-pin-hide-panel",
                                updated.pin_hide_panel_after_pin,
                            );
                            cx.notify();
                        }
                    }),
                ),
                opacity_row,
            ],
            glass,
        )
    }

    fn render_behavior_toggles_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        glass: &GlassTokens,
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

        let paste_auto_enabled = cfg.paste_mode == PasteActionMode::AutoPaste;
        let mut rows = vec![
            clean_toggle_row(
                "toggle-edge-snap",
                &t!("settings.general.auto_edge_snap"),
                &t!("settings.general.auto_edge_snap_sub"),
                cfg.auto_edge_snap,
                self.toggle_motion("toggle-edge-snap", cfg.auto_edge_snap),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_edge_snap.update_config(|c| {
                        c.auto_edge_snap = !c.auto_edge_snap;
                    });
                    this.trigger_toggle_motion("toggle-edge-snap", updated.auto_edge_snap);
                    cx.notify();
                }),
            ),
            clean_toggle_row(
                "toggle-paste-auto",
                &t!("settings.general.paste_auto"),
                &t!("settings.general.paste_copy"),
                paste_auto_enabled,
                self.toggle_motion("toggle-paste-auto", paste_auto_enabled),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_paste.update_config(|c| {
                        c.paste_mode = if c.paste_mode == PasteActionMode::AutoPaste {
                            PasteActionMode::CopyOnly
                        } else {
                            PasteActionMode::AutoPaste
                        };
                    });
                    this.trigger_toggle_motion(
                        "toggle-paste-auto",
                        updated.paste_mode == PasteActionMode::AutoPaste,
                    );
                    cx.notify();
                }),
            ),
            clean_toggle_row(
                "toggle-paste-plain-default",
                &t!("settings.general.paste_plain_default"),
                &t!("settings.general.paste_plain_default_sub"),
                cfg.paste_plain_text_by_default,
                self.toggle_motion(
                    "toggle-paste-plain-default",
                    cfg.paste_plain_text_by_default,
                ),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_paste_plain.update_config(|c| {
                        c.paste_plain_text_by_default = !c.paste_plain_text_by_default;
                    });
                    this.trigger_toggle_motion(
                        "toggle-paste-plain-default",
                        updated.paste_plain_text_by_default,
                    );
                    cx.notify();
                }),
            ),
            clean_toggle_row(
                "toggle-show-tray-icon",
                &t!("settings.general.show_tray_icon"),
                &t!("settings.general.show_tray_icon_sub"),
                cfg.show_tray_icon,
                self.toggle_motion("toggle-show-tray-icon", cfg.show_tray_icon),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_tray_icon.update_config(|c| {
                        c.show_tray_icon = !c.show_tray_icon;
                    });
                    this.trigger_toggle_motion("toggle-show-tray-icon", updated.show_tray_icon);
                    cx.notify();
                }),
            ),
        ];

        if !cfg.show_tray_icon {
            rows.push(
                div()
                    .w_full()
                    .px(px(13.0))
                    .py(px(6.0))
                    .text_size(px(9.5))
                    .line_height(px(13.0))
                    .text_color(palette.accent_amber)
                    .child(
                        t!(
                            "settings.general.show_tray_hidden_hint",
                            hotkey = cfg.toggle_hotkey.as_str()
                        )
                        .to_string(),
                    )
                    .into_any_element(),
            );
        }

        rows.extend([
            clean_toggle_row(
                "toggle-hide-capsule-fullscreen",
                &t!("settings.general.hide_capsule_fullscreen"),
                &t!("settings.general.hide_capsule_fullscreen_sub"),
                cfg.hide_capsule_in_fullscreen,
                self.toggle_motion(
                    "toggle-hide-capsule-fullscreen",
                    cfg.hide_capsule_in_fullscreen,
                ),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_hide_fullscreen.update_config(|c| {
                        c.hide_capsule_in_fullscreen = !c.hide_capsule_in_fullscreen;
                    });
                    this.trigger_toggle_motion(
                        "toggle-hide-capsule-fullscreen",
                        updated.hide_capsule_in_fullscreen,
                    );
                    cx.notify();
                }),
            ),
            clean_toggle_row(
                "toggle-move-to-top",
                &t!("settings.general.move_to_top_on_use"),
                &t!("settings.general.move_to_top_on_use_sub"),
                cfg.move_to_top_on_use,
                self.toggle_motion("toggle-move-to-top", cfg.move_to_top_on_use),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_move_top.update_config(|c| {
                        c.move_to_top_on_use = !c.move_to_top_on_use;
                    });
                    this.trigger_toggle_motion("toggle-move-to-top", updated.move_to_top_on_use);
                    cx.notify();
                }),
            ),
            clean_toggle_row(
                "toggle-launch-startup",
                &t!("settings.general.launch_startup"),
                &t!("settings.general.launch_startup_sub"),
                cfg.launch_at_startup,
                self.toggle_motion("toggle-launch-startup", cfg.launch_at_startup),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_startup.update_config(|c| {
                        c.launch_at_startup = !c.launch_at_startup;
                    });
                    this.trigger_toggle_motion("toggle-launch-startup", updated.launch_at_startup);
                    cx.notify();
                }),
            ),
            clean_toggle_row(
                "toggle-remember-compact",
                &t!("settings.general.remember_compact"),
                &t!("settings.general.remember_compact_sub"),
                cfg.remember_compact_mode,
                self.toggle_motion("toggle-remember-compact", cfg.remember_compact_mode),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_remember.update_config(|c| {
                        c.remember_compact_mode = !c.remember_compact_mode;
                    });
                    this.trigger_toggle_motion(
                        "toggle-remember-compact",
                        updated.remember_compact_mode,
                    );
                    cx.notify();
                }),
            ),
            clean_toggle_row(
                "toggle-smooth-morph",
                &t!("settings.general.smooth_morph"),
                &t!("settings.general.smooth_morph_sub"),
                cfg.smooth_collapse_animation,
                self.toggle_motion("toggle-smooth-morph", cfg.smooth_collapse_animation),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_smooth.update_config(|c| {
                        c.smooth_collapse_animation = !c.smooth_collapse_animation;
                    });
                    this.trigger_toggle_motion(
                        "toggle-smooth-morph",
                        updated.smooth_collapse_animation,
                    );
                    cx.notify();
                }),
            ),
            clean_toggle_row(
                "toggle-hide-fav-all",
                &t!("settings.general.hide_favorites_in_all"),
                &t!("settings.general.hide_favorites_in_all_sub"),
                cfg.hide_favorites_in_all,
                self.toggle_motion("toggle-hide-fav-all", cfg.hide_favorites_in_all),
                glass,
                cx.listener(move |this, _, _, cx| {
                    let updated = rt_hide_fav.update_config(|c| {
                        c.hide_favorites_in_all = !c.hide_favorites_in_all;
                    });
                    this.trigger_toggle_motion(
                        "toggle-hide-fav-all",
                        updated.hide_favorites_in_all,
                    );
                    cx.notify();
                }),
            ),
        ]);

        divided_card(rows, glass)
    }
}

fn interactive_hotkey_row(
    id: &'static str,
    label: &str,
    combo: &str,
    recording: bool,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let pill_text = if recording {
        t!("settings.general.hotkey_press_prompt").to_string()
    } else {
        format_hotkey_display(combo)
    };
    div()
        .w_full()
        .p(px(3.0))
        .child(
            div()
                .id(id)
                .cursor_pointer()
                .w_full()
                .rounded(px(10.0))
                .px(px(10.0))
                .py(px(4.5))
                .hover(|s| s.bg(glass.row_hover_bg))
                .active(|s| s.opacity(0.90))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    reset_blind_drag_click_guard();
                })
                .on_click(move |ev, win, cx| {
                    if !was_blind_drag_consumed() {
                        on_click(ev, win, cx);
                    }
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(px(16.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.text_body)
                        .truncate()
                        .child(label.to_owned()),
                )
                .child(keycap_pill(pill_text, recording, glass)),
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
