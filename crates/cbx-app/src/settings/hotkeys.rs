//! Hotkeys preferences page providing four live global hotkey recording cards,
//! smart hybrid / hold-to-peek / toggle activation mode selection, stationary mouse-button
//! hold invocation, capability-gated native `Win+V` registry takeover, and a read-only
//! panel keyboard shortcut cheat sheet.

use std::rc::Rc;

use cbx_model::{AppConfig, HotkeyTriggerMode, LayoutSpec, MouseTriggerButton};
use cbx_ui_primitives::{
    ThemePalette, inter_font_family, mono_font_family, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, FontWeight, Window, div, px};

use crate::platform_bridge::ui_weight_bold;
use crate::runtime::HotkeySlot;

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SegmentedTrackSpec, bento_horizontal_card, bento_subcard,
    bento_switch_card, bi, sec_head, sec_pill_btn, segmented_track_bar, spx, two_col_row,
};

impl SettingsView {
    /// Renders the Hotkeys settings page.
    pub(super) fn render_hotkeys(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let hotkey_state = self.cached_capabilities.global_hotkey_state();
        let disabled = !hotkey_state.is_usable();
        let runtime_issue = self.runtime.last_hotkey_issue();

        let rt_reset = Rc::clone(&self.runtime);
        let reset_pill = (!disabled).then(|| {
            sec_pill_btn(
                "settings-reset-hotkeys",
                &crate::t!("settings.general.reset_hotkeys"),
                palette.bg_subcard,
                palette.text_tertiary,
                None,
                s,
                cx.listener(move |this, _, _, cx| {
                    this.stop_hotkey_recording();
                    this.hotkey_error = rt_reset.reset_default_hotkeys().err();
                    cx.notify();
                }),
            )
        });

        let cards_grid = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 8.0)))
            .child(two_col_row(
                hotkey_record_card(
                    "hotkey-row-toggle",
                    bi(cfg.locale, "唤出 / 隐藏主面板", "Toggle Main Panel"),
                    &cfg.toggle_hotkey,
                    true,
                    self.recording_hotkey == Some(HotkeySlot::Toggle),
                    disabled,
                    s,
                    palette,
                    cx.listener(move |this, _, window, cx| {
                        if !disabled {
                            this.begin_hotkey_recording(HotkeySlot::Toggle, window, cx);
                        }
                    }),
                ),
                hotkey_record_card(
                    "hotkey-row-queue-advance",
                    &crate::t!("settings.hotkeys.queue_advance_card"),
                    &cfg.queue_paste_hotkey,
                    false,
                    self.recording_hotkey == Some(HotkeySlot::QueueAdvance),
                    disabled,
                    s,
                    palette,
                    cx.listener(move |this, _, window, cx| {
                        if !disabled {
                            this.begin_hotkey_recording(HotkeySlot::QueueAdvance, window, cx);
                        }
                    }),
                ),
                8.0,
                s,
            ))
            .child(two_col_row(
                hotkey_record_card(
                    "hotkey-row-compact",
                    bi(cfg.locale, "切换单双栏模式", "Toggle Slim / Dual"),
                    &cfg.compact_hotkey,
                    false,
                    self.recording_hotkey == Some(HotkeySlot::Compact),
                    disabled,
                    s,
                    palette,
                    cx.listener(move |this, _, window, cx| {
                        if !disabled {
                            this.begin_hotkey_recording(HotkeySlot::Compact, window, cx);
                        }
                    }),
                ),
                hotkey_record_card(
                    "hotkey-row-pause",
                    bi(cfg.locale, "暂停 / 恢复监听", "Pause / Resume Watch"),
                    &cfg.pause_hotkey,
                    false,
                    self.recording_hotkey == Some(HotkeySlot::Pause),
                    disabled,
                    s,
                    palette,
                    cx.listener(move |this, _, window, cx| {
                        if !disabled {
                            this.begin_hotkey_recording(HotkeySlot::Pause, window, cx);
                        }
                    }),
                ),
                8.0,
                s,
            ))
            .into_any_element();

        let trig_spec = SegmentedTrackSpec {
            pill_pad_y: 3.0,
            pill_pad_x: 7.0,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let rt_trig = Rc::clone(&self.runtime);
        let trig_items: Vec<(String, bool, SegmentClickHandler)> = vec![
            (
                bi(cfg.locale, "智能混合", "Smart Hybrid").to_owned(),
                cfg.hotkey_trigger_mode == HotkeyTriggerMode::SmartHybrid,
                Rc::new(cx.listener({
                    let rt = Rc::clone(&rt_trig);
                    move |_, _, _, cx| {
                        rt.update_config(|c| {
                            c.hotkey_trigger_mode = HotkeyTriggerMode::SmartHybrid;
                        });
                        cx.notify();
                    }
                })),
            ),
            (
                bi(cfg.locale, "按住显示", "Hold to Peek").to_owned(),
                cfg.hotkey_trigger_mode == HotkeyTriggerMode::HoldToPeek,
                Rc::new(cx.listener({
                    let rt = Rc::clone(&rt_trig);
                    move |_, _, _, cx| {
                        rt.update_config(|c| {
                            c.hotkey_trigger_mode = HotkeyTriggerMode::HoldToPeek;
                        });
                        cx.notify();
                    }
                })),
            ),
            (
                bi(cfg.locale, "点按切换", "Tap Toggle").to_owned(),
                cfg.hotkey_trigger_mode == HotkeyTriggerMode::Toggle,
                Rc::new(cx.listener(move |_, _, _, cx| {
                    rt_trig.update_config(|c| {
                        c.hotkey_trigger_mode = HotkeyTriggerMode::Toggle;
                    });
                    cx.notify();
                })),
            ),
        ];

        let trigger_card = bento_horizontal_card(
            &crate::t!("settings.general.hotkey_mode"),
            None,
            Some(&crate::t!("settings.general.hotkey_mode_sub")),
            segmented_track_bar("hotkey-trigger-seg", trig_spec, bold, trig_items, palette),
            11.0,
            13.0,
            12.0,
            s,
            bold,
            palette,
        );

        let mouse_spec = SegmentedTrackSpec {
            pill_pad_y: 3.0,
            pill_pad_x: 6.5,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let mouse_items: Vec<(String, bool, SegmentClickHandler)> = MouseTriggerButton::ALL
            .iter()
            .copied()
            .map(|button| {
                let rt_mouse = Rc::clone(&self.runtime);
                let label = crate::t!(button.i18n_key()).into_owned();
                let active = cfg.mouse_trigger_button == button;
                let handler: SegmentClickHandler = Rc::new(cx.listener(move |_, _, _, cx| {
                    rt_mouse.update_config(|c| {
                        c.mouse_trigger_button = button;
                    });
                    cx.notify();
                }));
                (label, active, handler)
            })
            .collect();

        let mouse_trigger_card = div()
            .w_full()
            .debug_selector(|| "mouse-trigger-card".to_owned())
            .child(bento_horizontal_card(
                &crate::t!("settings.hotkeys.mouse_trigger_title"),
                None,
                Some(&crate::t!("settings.hotkeys.mouse_trigger_sub")),
                segmented_track_bar("mouse-trigger-seg", mouse_spec, bold, mouse_items, palette),
                10.5,
                13.0,
                12.0,
                s,
                bold,
                palette,
            ))
            .into_any_element();

        let supports_win_v = self.runtime.platform.supports_native_win_v_takeover();
        let win_v_active = supports_win_v
            && self.runtime.platform.is_native_win_v_takeover_enabled()
            && cfg.toggle_hotkey.eq_ignore_ascii_case("Win+V");
        let win_v_section = supports_win_v.then(|| {
            div()
                .w_full()
                .debug_selector(|| "win-v-takeover-section".to_owned())
                .flex()
                .flex_col()
                .gap(px(spx(s, 8.0)))
                .child(sec_head(
                    &crate::t!("settings.hotkeys.win_v_section_title"),
                    None,
                    s,
                    bold,
                    palette,
                ))
                .child(bento_switch_card(
                    "toggle-native-win-v",
                    &crate::t!("settings.hotkeys.win_v_title"),
                    &crate::t!("settings.hotkeys.win_v_sub"),
                    win_v_active,
                    disabled,
                    s,
                    bold,
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        if disabled {
                            return;
                        }
                        this.stop_hotkey_recording();
                        let next_enable = !win_v_active;
                        match this.runtime.platform.set_native_win_v_takeover(next_enable) {
                            Ok(()) => {
                                if next_enable {
                                    match this
                                        .runtime
                                        .update_hotkey(HotkeySlot::Toggle, "Win+V".to_owned())
                                    {
                                        Ok(()) => {
                                            this.hotkey_error = None;
                                        }
                                        Err(err) => {
                                            this.hotkey_error = Some(
                                                crate::t!(
                                                    "settings.general.hotkey_err_conflict",
                                                    reason = err
                                                )
                                                .into_owned(),
                                            );
                                        }
                                    }
                                } else {
                                    this.hotkey_error = None;
                                    if this
                                        .runtime
                                        .snapshot_config()
                                        .toggle_hotkey
                                        .eq_ignore_ascii_case("Win+V")
                                        && let Err(err) = this
                                            .runtime
                                            .update_hotkey(HotkeySlot::Toggle, "Alt+V".to_owned())
                                    {
                                        this.hotkey_error = Some(
                                            crate::t!(
                                                "settings.general.hotkey_err_conflict",
                                                reason = err
                                            )
                                            .into_owned(),
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                this.hotkey_error = Some(err.to_string());
                            }
                        }
                        cx.notify();
                    }),
                ))
                .when(win_v_active, |el| {
                    el.child(
                        div()
                            .id("win-v-active-hint")
                            .debug_selector(|| "win-v-active-hint".to_owned())
                            .w_full()
                            .rounded(px(spx(s, 8.0)))
                            .bg(palette.accent_blue_soft)
                            .py(px(spx(s, 6.0)))
                            .px(px(spx(s, 10.0)))
                            .text_size(px(spx(s, 9.2)))
                            .line_height(px(spx(s, 12.5)))
                            .text_color(palette.accent_blue)
                            .child(crate::t!("settings.hotkeys.win_v_active_hint").into_owned()),
                    )
                })
                .into_any_element()
        });

        let is_cmd_mod = self.cached_capabilities.primary_modifier_is_command;
        let num_key_label = cbx_model::cheatsheet_quick_paste_range_label(is_cmd_mod);
        let pin_screen_key_label =
            cbx_model::ShortcutAction::PinToScreen.cheatsheet_label(is_cmd_mod);
        let pin_fav_key_label = cbx_model::cheatsheet_pin_and_favorite_label(is_cmd_mod);
        let enter_pair_label = cbx_model::cheatsheet_enter_pair_label();
        let space_label =
            cbx_model::ShortcutAction::ToggleSpacePreview.cheatsheet_label(is_cmd_mod);
        let esc_label = cbx_model::ShortcutAction::HideOrClearSearch.cheatsheet_label(is_cmd_mod);
        let cheat_sheet = bento_subcard(
            10.0,
            13.0,
            7.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 10.0)))
                .child(cheat_sheet_cell(
                    num_key_label,
                    &crate::t!("settings.general.cheatsheet_1_9"),
                    s,
                    palette,
                ))
                .child(cheat_sheet_cell(
                    enter_pair_label,
                    &crate::t!("settings.general.cheatsheet_enter"),
                    s,
                    palette,
                )),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 10.0)))
                .child(cheat_sheet_cell(
                    pin_screen_key_label,
                    &crate::t!("settings.general.cheatsheet_pin_screen"),
                    s,
                    palette,
                ))
                .child(cheat_sheet_cell(
                    pin_fav_key_label,
                    &crate::t!("settings.general.cheatsheet_pin_fav"),
                    s,
                    palette,
                )),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 10.0)))
                .child(cheat_sheet_cell(
                    space_label,
                    &crate::t!("settings.general.cheatsheet_space"),
                    s,
                    palette,
                ))
                .child(cheat_sheet_cell(
                    esc_label,
                    &crate::t!("settings.general.cheatsheet_esc"),
                    s,
                    palette,
                )),
        )
        .into_any_element();

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 10.0)))
            .child(sec_head(
                &crate::t!("settings.general.hotkey_global_section_title"),
                reset_pill,
                s,
                bold,
                palette,
            ))
            .child(cards_grid)
            .when_some(self.hotkey_error.clone(), |el, err| {
                el.child(hotkey_notice_banner(&err, true, s, palette))
            })
            .when_some(
                runtime_issue.filter(|_| self.hotkey_error.is_none() && !disabled),
                |el, issue| el.child(hotkey_notice_banner(&issue, false, s, palette)),
            )
            .when(self.runtime.is_hotkey_hook_active(), |el| {
                el.child(
                    div()
                        .text_size(px(spx(s, 9.2)))
                        .line_height(px(spx(s, 12.5)))
                        .text_color(palette.text_muted)
                        .child(
                            crate::t!("settings.general.hotkey_system_hook_active").into_owned(),
                        ),
                )
            })
            .when_some(hotkey_state.reason_locale_key(), |el, reason_key| {
                el.child(hotkey_notice_banner(
                    &crate::i18n::translate(reason_key),
                    false,
                    s,
                    palette,
                ))
            })
            .when_some(win_v_section, |el, sec| el.child(sec))
            .child(sec_head(
                &crate::t!("settings.general.hotkey_mechanism_section_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(trigger_card)
            .child(sec_head(
                &crate::t!("settings.hotkeys.mouse_section_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(mouse_trigger_card)
            .child(sec_head(
                &crate::t!("settings.general.hotkey_cheatsheet_section_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(cheat_sheet)
            .into_any_element()
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "hotkey recorder card binds id, title, combo, primary/recording/disabled states, scale, theme, and click callback"
)]
fn hotkey_record_card(
    id: &'static str,
    label: &str,
    combo: &str,
    is_primary_slot: bool,
    recording: bool,
    disabled: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let pill_text = if recording {
        crate::t!("settings.general.hotkey_press_prompt").into_owned()
    } else {
        format_hotkey_display(combo)
    };
    let highlighted = recording || is_primary_slot;
    let (pill_bg, pill_fg) = if disabled {
        (palette.bg_control_secondary, palette.text_muted)
    } else if highlighted {
        (palette.bg_selected, palette.accent_blue)
    } else {
        (palette.bg_control_secondary, palette.text_primary)
    };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .when(!disabled, |el| el.cursor_pointer())
        .when(disabled, |el| el.opacity(0.55))
        .flex_1()
        .min_w_0()
        .min_h(px(spx(ui_scale, 63.0)))
        .rounded(px(spx(ui_scale, LayoutSpec::SETTINGS_CARD_RADIUS)))
        .bg(palette.bg_subcard)
        .when(!disabled, |el| {
            el.hover(|st| st.bg(palette.accent_blue_soft))
        })
        .pt(px(spx(ui_scale, 10.0)))
        .pb(px(spx(ui_scale, 11.0)))
        .px(px(spx(ui_scale, 11.0)))
        .flex()
        .flex_col()
        .items_start()
        .justify_between()
        .gap(px(spx(ui_scale, 8.0)))
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(
            div()
                .w_full()
                .text_size(px(spx(ui_scale, 9.5)))
                .line_height(px(spx(ui_scale, 12.5)))
                .text_color(palette.text_muted)
                .truncate()
                .child(label.to_owned()),
        )
        .child(
            div()
                .max_w_full()
                .rounded(px(spx(ui_scale, 6.0)))
                .bg(pill_bg)
                .py(px(spx(ui_scale, 4.5)))
                .px(px(spx(ui_scale, 9.0)))
                .font_family(mono_font_family())
                .text_size(px(spx(ui_scale, 10.5)))
                .line_height(px(spx(ui_scale, 14.0)))
                .font_weight(FontWeight::BOLD)
                .text_color(pill_fg)
                .truncate()
                .child(pill_text),
        )
        .into_any_element()
}

fn cheat_sheet_cell(
    keycap: &str,
    description: &str,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(spx(ui_scale, 7.0)))
        .child(
            div()
                .flex_shrink_0()
                .rounded(px(spx(ui_scale, 5.0)))
                .bg(palette.bg_control_secondary)
                .py(px(spx(ui_scale, 2.5)))
                .px(px(spx(ui_scale, 6.0)))
                .font_family(inter_font_family())
                .text_size(px(spx(ui_scale, 8.8)))
                .line_height(px(spx(ui_scale, 11.5)))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_secondary)
                .child(keycap.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(spx(ui_scale, 9.2)))
                .line_height(px(spx(ui_scale, 12.0)))
                .text_color(palette.text_muted)
                .truncate()
                .child(description.to_owned()),
        )
        .into_any_element()
}

fn hotkey_notice_banner(
    msg: &str,
    is_error: bool,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let (bg, fg) = if is_error {
        (palette.accent_red_soft, palette.accent_red)
    } else {
        (palette.accent_amber_soft, palette.accent_amber_ink)
    };
    div()
        .w_full()
        .rounded(px(spx(ui_scale, 8.0)))
        .bg(bg)
        .py(px(spx(ui_scale, 6.0)))
        .px(px(spx(ui_scale, 10.0)))
        .text_size(px(spx(ui_scale, 9.2)))
        .line_height(px(spx(ui_scale, 12.5)))
        .text_color(fg)
        .child(msg.to_owned())
        .into_any_element()
}

fn format_hotkey_display(combo: &str) -> String {
    combo.replace('+', " + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_display_formats_plus_delimiters_cleanly() {
        assert_eq!(format_hotkey_display("Alt+V"), "Alt + V");
        assert_eq!(format_hotkey_display("Ctrl+Alt+P"), "Ctrl + Alt + P");
        assert_eq!(format_hotkey_display("F9"), "F9");
    }
}
