//! Window & Sticker preferences page covering main panel popup positioning, focus-blur
//! capsule docking, pointer-leave collapse delay, edge snapping, fullscreen avoidance,
//! and desktop pin-sticker behavior.

use std::rc::Rc;

use cbx_model::{
    AppConfig, CapabilityState, CapsuleExpandTrigger, LayoutSpec, WindowBlurBehavior,
    WindowPopupPosition,
};
use cbx_ui_primitives::ThemePalette;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SegmentedTrackSpec, bento_horizontal_card, bento_switch_card, bi,
    sec_head, segmented_track_bar, spx, two_col_row,
};

impl SettingsView {
    /// Renders the Window & Sticker settings page.
    pub(super) fn render_window_sticker(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let caret_state = self.cached_capabilities.foreground_caret_state();
        let popup_sub = if cfg.popup_position == WindowPopupPosition::FollowCaret {
            match caret_state {
                CapabilityState::Supported => {
                    crate::t!(cfg.popup_position.desc_i18n_key()).into_owned()
                }
                CapabilityState::Degraded { reason } => {
                    crate::i18n::translate(reason.locale_key()).into_owned()
                }
                CapabilityState::Unsupported { .. } => {
                    crate::t!("settings.general.popup_pos_caret_fallback_sub").into_owned()
                }
            }
        } else {
            crate::t!(cfg.popup_position.desc_i18n_key()).into_owned()
        };

        let popup_spec = SegmentedTrackSpec {
            pill_pad_y: 3.0,
            pill_pad_x: 7.0,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let popup_items: Vec<(String, bool, SegmentClickHandler)> = WindowPopupPosition::ALL
            .iter()
            .copied()
            .map(|pos| {
                let rt = Rc::clone(&self.runtime);
                let label = match pos {
                    WindowPopupPosition::FollowCaret => {
                        bi(cfg.locale, "输入光标", "Input Caret").to_owned()
                    }
                    WindowPopupPosition::RememberLast => {
                        bi(cfg.locale, "记住位置", "Remember").to_owned()
                    }
                    _ => crate::t!(pos.i18n_key()).into_owned(),
                };
                (
                    label,
                    cfg.popup_position == pos,
                    Rc::new(cx.listener(move |_, _, _, cx| {
                        rt.update_config(|c| c.popup_position = pos);
                        cx.notify();
                    })) as SegmentClickHandler,
                )
            })
            .collect();

        let popup_pos_card = bento_horizontal_card(
            &crate::t!("settings.general.popup_position"),
            None,
            Some(&popup_sub),
            segmented_track_bar("popup-pos-seg", popup_spec, bold, popup_items, palette),
            9.0,
            12.0,
            11.0,
            s,
            bold,
            palette,
        );

        let full_seg_spec = SegmentedTrackSpec {
            pill_pad_y: 3.0,
            pill_pad_x: 7.0,
            font_px: 9.2,
            ..SegmentedTrackSpec::settings_full_width(s)
        };
        let capsule_supported = self.cached_capabilities.edge_capsule_docking;
        let effective_blur = cfg.effective_blur_behavior(&self.cached_capabilities);
        let rt_blur = Rc::clone(&self.runtime);
        let blur_title = if capsule_supported {
            crate::t!("settings.general.blur_behavior").into_owned()
        } else {
            format!(
                "{} · {}",
                crate::t!("settings.general.blur_behavior"),
                bi(
                    cfg.locale,
                    "Wayland 自动隐藏并释放显存",
                    "Wayland Auto-Hide"
                )
            )
        };
        let blur_card = vertical_seg_subcard(
            &blur_title,
            segmented_track_bar(
                "win-blur-seg",
                full_seg_spec,
                bold,
                vec![
                    (
                        bi(cfg.locale, "悬浮胶囊", "Floating Capsule").to_owned(),
                        effective_blur == WindowBlurBehavior::DockRightCapsule,
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_blur);
                            move |_, _, _, cx| {
                                if capsule_supported {
                                    rt.update_config(|c| {
                                        c.blur_behavior = WindowBlurBehavior::DockRightCapsule;
                                    });
                                    cx.notify();
                                }
                            }
                        })),
                    ),
                    (
                        bi(cfg.locale, "自动隐藏", "Auto Hide").to_owned(),
                        effective_blur == WindowBlurBehavior::AutoHide,
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_blur.update_config(|c| {
                                c.blur_behavior = WindowBlurBehavior::AutoHide;
                            });
                            cx.notify();
                        })),
                    ),
                ],
                palette,
            ),
            s,
            bold,
            palette,
        );

        let rt_trig = Rc::clone(&self.runtime);
        let expand_card = vertical_seg_subcard(
            &crate::t!("settings.general.capsule_trigger"),
            segmented_track_bar(
                "capsule-expand-seg",
                full_seg_spec,
                bold,
                vec![
                    (
                        crate::t!("settings.general.capsule_trigger_hover").into_owned(),
                        cfg.capsule_expand_trigger == CapsuleExpandTrigger::Hover,
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_trig);
                            move |_, _, _, cx| {
                                rt.update_config(|c| {
                                    c.capsule_expand_trigger = CapsuleExpandTrigger::Hover;
                                });
                                cx.notify();
                            }
                        })),
                    ),
                    (
                        crate::t!("settings.general.capsule_trigger_click").into_owned(),
                        cfg.capsule_expand_trigger == CapsuleExpandTrigger::Click,
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_trig.update_config(|c| {
                                c.capsule_expand_trigger = CapsuleExpandTrigger::Click;
                            });
                            cx.notify();
                        })),
                    ),
                ],
                palette,
            ),
            s,
            bold,
            palette,
        );
        let win_seg_row = two_col_row(blur_card, expand_card, 8.0, s);

        let delay_spec = SegmentedTrackSpec {
            pill_pad_y: 3.0,
            pill_pad_x: 6.5,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let delay_items: Vec<(String, bool, SegmentClickHandler)> =
            AppConfig::CAPSULE_COLLAPSE_DELAY_PRESETS_MS
                .iter()
                .copied()
                .map(|ms| {
                    let rt = Rc::clone(&self.runtime);
                    (
                        format_collapse_delay_label(ms),
                        cfg.capsule_collapse_delay_ms == ms,
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt.update_config(|c| c.capsule_collapse_delay_ms = ms);
                            cx.notify();
                        })) as SegmentClickHandler,
                    )
                })
                .collect();
        let delay_card = bento_horizontal_card(
            &crate::t!("settings.general.capsule_collapse_delay"),
            None,
            Some(&crate::t!("settings.general.capsule_collapse_delay_sub")),
            segmented_track_bar("capsule-delay-seg", delay_spec, bold, delay_items, palette),
            8.0,
            12.0,
            11.0,
            s,
            bold,
            palette,
        );

        let rt_snap = Rc::clone(&self.runtime);
        let rt_fs = Rc::clone(&self.runtime);
        let win_sw_row = two_col_row(
            bento_switch_card(
                "toggle-edge-snap",
                bi(
                    cfg.locale,
                    "胶囊靠近屏幕边缘自动磁吸",
                    "Auto-Snap Capsule Near Edges",
                ),
                bi(
                    cfg.locale,
                    "靠近边缘自动磁吸悬浮，拖至中间自由停驻",
                    "Snap near edges or float freely anywhere",
                ),
                cfg.auto_edge_snap,
                !capsule_supported,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_snap.update_config(|c| c.auto_edge_snap = !c.auto_edge_snap);
                    cx.notify();
                }),
            ),
            bento_switch_card(
                "toggle-hide-capsule-fullscreen",
                bi(
                    cfg.locale,
                    "全屏游戏自动隐藏胶囊",
                    "Hide Capsule in Fullscreen",
                ),
                bi(
                    cfg.locale,
                    "退出全屏后自动恢复显示",
                    "Restore automatically on exit",
                ),
                cfg.hide_capsule_in_fullscreen,
                false,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_fs.update_config(|c| {
                        c.hide_capsule_in_fullscreen = !c.hide_capsule_in_fullscreen;
                    });
                    cx.notify();
                }),
            ),
            8.0,
            s,
        );

        let opacity_spec = SegmentedTrackSpec {
            pill_pad_y: 3.0,
            pill_pad_x: 7.0,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let opacity_items: Vec<(String, bool, SegmentClickHandler)> =
            AppConfig::PIN_OPACITY_PRESETS
                .iter()
                .copied()
                .map(|pct| {
                    let rt = Rc::clone(&self.runtime);
                    (
                        format!("{pct}%"),
                        cfg.pin_default_opacity_percent == pct,
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt.update_config(|c| c.pin_default_opacity_percent = pct);
                            cx.notify();
                        })) as SegmentClickHandler,
                    )
                })
                .collect();
        let pin_opacity_card = bento_horizontal_card(
            &crate::t!("settings.general.pin_default_opacity"),
            None,
            Some(&crate::t!("settings.general.pin_default_opacity_sub")),
            segmented_track_bar(
                "pin-opacity-seg",
                opacity_spec,
                bold,
                opacity_items,
                palette,
            ),
            8.0,
            12.0,
            11.0,
            s,
            bold,
            palette,
        );

        let rt_pin_dbl = Rc::clone(&self.runtime);
        let rt_pin_hide = Rc::clone(&self.runtime);
        let pin_sw_row = two_col_row(
            bento_switch_card(
                "toggle-pin-dblclick",
                &crate::t!("settings.general.pin_dblclick_close"),
                bi(
                    cfg.locale,
                    "也可按 Esc 或 × 关闭",
                    "Esc or close button still works",
                ),
                cfg.pin_double_click_close,
                false,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_pin_dbl.update_config(|c| {
                        c.pin_double_click_close = !c.pin_double_click_close;
                    });
                    cx.notify();
                }),
            ),
            bento_switch_card(
                "toggle-pin-hide-panel",
                bi(
                    cfg.locale,
                    "贴出后自动收起主面板",
                    "Hide Panel After Pinning",
                ),
                bi(
                    cfg.locale,
                    "不遮挡参考贴纸内容",
                    "Keep pinned reference unobstructed",
                ),
                cfg.pin_hide_panel_after_pin,
                false,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_pin_hide.update_config(|c| {
                        c.pin_hide_panel_after_pin = !c.pin_hide_panel_after_pin;
                    });
                    cx.notify();
                }),
            ),
            8.0,
            s,
        );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 8.0)))
            .child(sec_head(
                &crate::t!("settings.general.window_capsule_section_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(popup_pos_card)
            .child(win_seg_row)
            .child(delay_card)
            .child(win_sw_row)
            .child(sec_head(
                &crate::t!("settings.general.pin_sticker_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(pin_opacity_card)
            .child(pin_sw_row)
            .into_any_element()
    }
}

fn vertical_seg_subcard(
    title: &str,
    track: AnyElement,
    ui_scale: f32,
    bold_weight: FontWeight,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .w_full()
        .rounded(px(spx(ui_scale, LayoutSpec::SETTINGS_CARD_RADIUS)))
        .bg(palette.bg_subcard)
        .pt(px(spx(ui_scale, 8.0)))
        .pb(px(spx(ui_scale, 9.0)))
        .px(px(spx(ui_scale, 11.0)))
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, 6.0)))
        .child(
            div()
                .text_size(px(spx(ui_scale, 10.0)))
                .line_height(px(spx(ui_scale, 13.0)))
                .font_weight(bold_weight)
                .text_color(palette.text_primary)
                .truncate()
                .child(title.to_owned()),
        )
        .child(track)
        .into_any_element()
}

fn format_collapse_delay_label(ms: u64) -> String {
    format!("{ms}ms")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapse_delay_presets_cover_four_configured_tiers_without_300ms() {
        let labels: Vec<String> = AppConfig::CAPSULE_COLLAPSE_DELAY_PRESETS_MS
            .iter()
            .copied()
            .map(format_collapse_delay_label)
            .collect();
        assert_eq!(labels, vec!["0ms", "650ms", "1000ms", "2000ms"]);
    }
}
