//! General & Paste preferences page covering default paste/copy behavior, plain-text stripping,
//! list reordering on use, favorite filtering in the All stream, and system startup/tray toggles.

use std::rc::Rc;

use cbx_model::{AppConfig, CapabilityState, LayoutSpec, PasteActionMode, SoundCue};
use cbx_ui_primitives::ThemePalette;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SegmentedTrackSpec, bento_horizontal_card, bento_subcard,
    bento_switch_card, bi, recessed_input_slot, sec_head, segmented_track_bar, spx, two_col_row,
};

impl SettingsView {
    /// Renders the General & Paste settings page.
    pub(super) fn render_general(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let auto_paste_state = self.cached_capabilities.auto_paste_state();
        let auto_paste_usable = auto_paste_state.is_usable();
        let paste_subtitle = match auto_paste_state {
            CapabilityState::Supported => crate::t!("settings.general.paste_auto_sub").into_owned(),
            CapabilityState::Degraded { reason } => {
                crate::i18n::translate(reason.locale_key()).into_owned()
            }
            CapabilityState::Unsupported { reason } => {
                crate::i18n::translate(reason.locale_key()).into_owned()
            }
        };

        let rt_paste = Rc::clone(&self.runtime);
        let paste_segments: Vec<(String, bool, SegmentClickHandler)> = vec![
            (
                crate::t!("settings.general.paste_auto_short").into_owned(),
                auto_paste_usable && cfg.paste_mode == PasteActionMode::AutoPaste,
                Rc::new(cx.listener({
                    let rt = Rc::clone(&rt_paste);
                    move |_, _, _, cx| {
                        if auto_paste_usable {
                            rt.update_config(|c| c.paste_mode = PasteActionMode::AutoPaste);
                            cx.notify();
                        }
                    }
                })),
            ),
            (
                crate::t!("settings.general.paste_copy_short").into_owned(),
                !auto_paste_usable || cfg.paste_mode == PasteActionMode::CopyOnly,
                Rc::new(cx.listener(move |_, _, _, cx| {
                    rt_paste.update_config(|c| c.paste_mode = PasteActionMode::CopyOnly);
                    cx.notify();
                })),
            ),
        ];

        let paste_mode_card = bento_horizontal_card(
            &crate::t!("settings.general.paste_mode"),
            None,
            Some(&paste_subtitle),
            segmented_track_bar(
                "paste-mode-seg",
                SegmentedTrackSpec::settings_compact(s),
                bold,
                paste_segments,
                palette,
            ),
            10.0,
            13.0,
            12.0,
            s,
            bold,
            palette,
        );

        let rt_plain = Rc::clone(&self.runtime);
        let rt_move_top = Rc::clone(&self.runtime);
        let row_a = two_col_row(
            bento_switch_card(
                "toggle-paste-plain-default",
                bi(cfg.locale, "默认纯文本粘贴", "Paste Plain Text"),
                bi(
                    cfg.locale,
                    "剥离网页与文档富文本样式",
                    "Strip rich web and document styles",
                ),
                cfg.paste_plain_text_by_default,
                false,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_plain.update_config(|c| {
                        c.paste_plain_text_by_default = !c.paste_plain_text_by_default;
                    });
                    cx.notify();
                }),
            ),
            bento_switch_card(
                "toggle-move-to-top",
                bi(cfg.locale, "用后移至列表顶部", "Move to Top on Use"),
                bi(
                    cfg.locale,
                    "置顶与收藏项顺序保持不变",
                    "Pinned item order stays intact",
                ),
                cfg.move_to_top_on_use,
                false,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_move_top.update_config(|c| {
                        c.move_to_top_on_use = !c.move_to_top_on_use;
                    });
                    cx.notify();
                }),
            ),
            8.0,
            s,
        );

        let rt_dual_img = Rc::clone(&self.runtime);
        let dual_image_card = div()
            .w_full()
            .debug_selector(|| "toggle-dual-image-paste".to_owned())
            .child(bento_switch_card(
                "toggle-dual-image-paste",
                &crate::t!("settings.general.dual_image_paste"),
                &crate::t!("settings.general.dual_image_paste_sub"),
                cfg.dual_channel_image_paste,
                false,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_dual_img.update_config(|c| {
                        c.dual_channel_image_paste = !c.dual_channel_image_paste;
                    });
                    cx.notify();
                }),
            ))
            .into_any_element();

        let rt_hide_fav = Rc::clone(&self.runtime);
        let hide_fav_card = bento_switch_card(
            "toggle-hide-fav-all",
            &crate::t!("settings.general.hide_favorites_in_all"),
            &crate::t!("settings.general.hide_favorites_in_all_sub"),
            cfg.hide_favorites_in_all,
            false,
            s,
            bold,
            palette,
            cx.listener(move |_, _, _, cx| {
                rt_hide_fav.update_config(|c| {
                    c.hide_favorites_in_all = !c.hide_favorites_in_all;
                });
                cx.notify();
            }),
        );

        let rt_snd_copy = Rc::clone(&self.runtime);
        let rt_snd_paste = Rc::clone(&self.runtime);
        let sound_cues_row = two_col_row(
            div()
                .w_full()
                .debug_selector(|| "toggle-sound-on-copy".to_owned())
                .child(bento_switch_card(
                    "toggle-sound-on-copy",
                    &crate::t!("settings.general.sound_on_copy"),
                    &crate::t!("settings.general.sound_on_copy_sub"),
                    cfg.sound_on_copy,
                    false,
                    s,
                    bold,
                    palette,
                    cx.listener(move |_, _, _, cx| {
                        let mut enabled_now = false;
                        rt_snd_copy.update_config(|c| {
                            c.sound_on_copy = !c.sound_on_copy;
                            enabled_now = c.sound_on_copy;
                        });
                        if enabled_now {
                            rt_snd_copy
                                .platform
                                .system
                                .play_sound_cue(SoundCue::CopyCaptured);
                        }
                        cx.notify();
                    }),
                ))
                .into_any_element(),
            div()
                .w_full()
                .debug_selector(|| "toggle-sound-on-paste".to_owned())
                .child(bento_switch_card(
                    "toggle-sound-on-paste",
                    &crate::t!("settings.general.sound_on_paste"),
                    &crate::t!("settings.general.sound_on_paste_sub"),
                    cfg.sound_on_paste,
                    false,
                    s,
                    bold,
                    palette,
                    cx.listener(move |_, _, _, cx| {
                        let mut enabled_now = false;
                        rt_snd_paste.update_config(|c| {
                            c.sound_on_paste = !c.sound_on_paste;
                            enabled_now = c.sound_on_paste;
                        });
                        if enabled_now {
                            rt_snd_paste
                                .platform
                                .system
                                .play_sound_cue(SoundCue::PasteDispatched);
                        }
                        cx.notify();
                    }),
                ))
                .into_any_element(),
            8.0,
            s,
        );

        let external_editor_card =
            bento_subcard(9.5, 13.0, 6.0, LayoutSpec::SETTINGS_CARD_RADIUS, s, palette)
                .id("external-editor-card")
                .debug_selector(|| "external-editor-card".to_owned())
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(spx(s, 1.5)))
                        .child(
                            div()
                                .text_size(px(spx(s, 10.2)))
                                .line_height(px(spx(s, 13.5)))
                                .font_weight(bold)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(crate::t!("settings.general.external_editor").into_owned()),
                        )
                        .child(
                            div()
                                .text_size(px(spx(s, 8.8)))
                                .line_height(px(spx(s, 12.0)))
                                .text_color(palette.text_muted)
                                .child(
                                    crate::t!("settings.general.external_editor_sub").into_owned(),
                                ),
                        ),
                )
                .child(recessed_input_slot(
                    "external-editor-input-shield",
                    &self.external_editor_input,
                    25.0,
                    9.5,
                    true,
                    None,
                    s,
                    palette,
                ))
                .into_any_element();

        let rt_startup = Rc::clone(&self.runtime);
        let rt_tray = Rc::clone(&self.runtime);
        let row_b = two_col_row(
            bento_switch_card(
                "toggle-launch-startup",
                bi(cfg.locale, "开机自动启动", "Launch at Startup"),
                bi(
                    cfg.locale,
                    "登录系统后静默驻留后台",
                    "Run silently in background on login",
                ),
                cfg.launch_at_startup,
                false,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_startup.update_config(|c| {
                        c.launch_at_startup = !c.launch_at_startup;
                    });
                    cx.notify();
                }),
            ),
            bento_switch_card(
                "toggle-show-tray-icon",
                bi(cfg.locale, "系统托盘常驻", "Resident System Tray"),
                bi(
                    cfg.locale,
                    "静默常驻内存 < 15 MB",
                    "Low standby memory footprint",
                ),
                cfg.show_tray_icon,
                false,
                s,
                bold,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_tray.update_config(|c| {
                        c.show_tray_icon = !c.show_tray_icon;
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
            .gap(px(spx(s, 10.0)))
            .child(sec_head(
                &crate::t!("settings.general.paste_section_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(paste_mode_card)
            .child(row_a)
            .child(dual_image_card)
            .child(hide_fav_card)
            .child(sound_cues_row)
            .child(external_editor_card)
            .child(sec_head(
                &crate::t!("settings.general.tray_startup_section_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(row_b)
            .when(!cfg.show_tray_icon, |el| {
                el.child(
                    div()
                        .w_full()
                        .rounded(px(spx(s, 8.0)))
                        .bg(palette.accent_amber_soft)
                        .py(px(spx(s, 6.0)))
                        .px(px(spx(s, 10.0)))
                        .text_size(px(spx(s, 9.2)))
                        .line_height(px(spx(s, 12.5)))
                        .text_color(palette.accent_amber_ink)
                        .child(
                            crate::t!(
                                "settings.general.show_tray_hidden_hint",
                                hotkey = cfg.toggle_hotkey.as_str()
                            )
                            .into_owned(),
                        ),
                )
            })
            .child(self.render_app_paste_rules_section(cfg, palette, cx))
            .into_any_element()
    }
}
