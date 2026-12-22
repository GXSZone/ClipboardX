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
use gpui_kit::{AnyElement, Context, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SegmentedTrackSpec, SettingsTitleStyle, SettingsTypography,
    bento_horizontal_card, bento_subcard, sec_head, segmented_track_bar, spx, title_subtitle_stack,
    two_col_row, vertical_seg_subcard,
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

        let (popup_pos_card, follow_monitor_card) =
            self.render_popup_position_cards(cfg, s, bold, palette, cx);

        let capsule_supported = self.cached_capabilities.edge_capsule_docking;
        let win_seg_row = self.render_capsule_blur_and_trigger_row(cfg, s, bold, palette, cx);

        let delay_spec = SegmentedTrackSpec {
            pill_pad_y: 3.5,
            pill_pad_x: 6.5,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let delay_card = bento_horizontal_card(
            &cbx_runtime::t!("settings.general.capsule_collapse_delay"),
            None,
            Some(&cbx_runtime::t!(
                "settings.general.capsule_collapse_delay_sub"
            )),
            self.config_enum_segmented(
                "capsule-delay-seg",
                delay_spec,
                bold,
                palette,
                cfg.portable.capsule_collapse_delay_ms,
                AppConfig::CAPSULE_COLLAPSE_DELAY_PRESETS_MS
                    .iter()
                    .copied()
                    .map(|ms| (format_collapse_delay_label(ms), ms)),
                |c, ms| c.portable.capsule_collapse_delay_ms = ms,
                cx,
            ),
            SettingsTypography::CARD_PAD_Y,
            12.0,
            11.0,
            s,
            palette,
        );

        let win_sw_row = two_col_row(
            self.config_switch_card(
                "toggle-edge-snap",
                &cbx_runtime::t!("settings.general.capsule_snap_label"),
                &cbx_runtime::t!("settings.general.capsule_snap_sub"),
                cfg.portable.auto_edge_snap,
                !capsule_supported,
                s,
                palette,
                cx,
                |c| c.portable.auto_edge_snap = !c.portable.auto_edge_snap,
            ),
            self.config_switch_card(
                "toggle-hide-capsule-fullscreen",
                &cbx_runtime::t!("settings.general.capsule_fullscreen_label"),
                &cbx_runtime::t!("settings.general.capsule_fullscreen_short_sub"),
                cfg.portable.hide_capsule_in_fullscreen,
                false,
                s,
                palette,
                cx,
                |c| c.portable.hide_capsule_in_fullscreen = !c.portable.hide_capsule_in_fullscreen,
            ),
            8.0,
            s,
        );

        let (pin_opacity_card, pin_sw_row) =
            self.render_pin_opacity_and_switch_rows(cfg, s, bold, palette, cx);

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 8.0)))
            .child(sec_head(
                &cbx_runtime::t!("settings.general.window_capsule_section_title"),
                None,
                s,
                palette,
            ))
            .child(popup_pos_card)
            .child(follow_monitor_card)
            .child(win_seg_row)
            .child(delay_card)
            .child(win_sw_row)
            .child(sec_head(
                &cbx_runtime::t!("settings.general.pin_sticker_title"),
                None,
                s,
                palette,
            ))
            .child(pin_opacity_card)
            .child(pin_sw_row)
            .into_any_element()
    }

    /// Renders the popup-position selector card and follow-cursor-monitor switch card.
    fn render_popup_position_cards(
        &self,
        cfg: &AppConfig,
        s: f32,
        bold: gpui_kit::FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> (AnyElement, AnyElement) {
        let caret_state = self.cached_capabilities.foreground_caret_state();
        let popup_sub = if cfg.portable.popup_position == WindowPopupPosition::FollowCaret {
            match caret_state {
                CapabilityState::Supported => {
                    cbx_runtime::t!(cfg.portable.popup_position.desc_i18n_key()).into_owned()
                }
                CapabilityState::Degraded { reason } => {
                    cbx_runtime::i18n::translate(reason.locale_key()).into_owned()
                }
                CapabilityState::Unsupported { .. } => {
                    cbx_runtime::t!("settings.general.popup_pos_caret_fallback_sub").into_owned()
                }
            }
        } else {
            cbx_runtime::t!(cfg.portable.popup_position.desc_i18n_key()).into_owned()
        };

        let popup_spec = SegmentedTrackSpec {
            pill_pad_y: 3.5,
            pill_pad_x: 6.0,
            ..SegmentedTrackSpec::settings_full_width(s)
        };
        let popup_track = self.config_enum_segmented(
            "popup-pos-seg",
            popup_spec,
            bold,
            palette,
            cfg.portable.popup_position,
            WindowPopupPosition::ALL.iter().copied().map(|pos| {
                let label = match pos {
                    WindowPopupPosition::FollowCaret => {
                        cbx_runtime::t!("settings.general.pos_caret_short").into_owned()
                    }
                    WindowPopupPosition::RememberLast => {
                        cbx_runtime::t!("settings.general.pos_remember_short").into_owned()
                    }
                    _ => cbx_runtime::t!(pos.i18n_key()).into_owned(),
                };
                (label, pos)
            }),
            |c, pos| c.portable.popup_position = pos,
            cx,
        );
        let popup_pos_card = bento_subcard(
            SettingsTypography::CARD_PAD_Y,
            12.0,
            7.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .debug_selector(|| "popup-pos-card".to_owned())
        .child(title_subtitle_stack(
            cbx_runtime::t!("settings.general.popup_position").into_owned(),
            Some(popup_sub),
            SettingsTitleStyle::Card,
            true,
            s,
            palette,
        ))
        .child(popup_track)
        .into_any_element();

        let follow_locked_by_cursor_mode =
            cfg.portable.popup_position == WindowPopupPosition::FollowCursor;
        let follow_monitor_enabled =
            follow_locked_by_cursor_mode || cfg.portable.follow_cursor_monitor;
        let follow_monitor_sub = if follow_locked_by_cursor_mode {
            cbx_runtime::t!("settings.general.follow_cursor_monitor_locked_sub")
        } else {
            cbx_runtime::t!("settings.general.follow_cursor_monitor_sub")
        };
        let follow_monitor_card = self.config_switch_card(
            "toggle-follow-cursor-monitor",
            &cbx_runtime::t!("settings.general.follow_cursor_monitor"),
            &follow_monitor_sub,
            follow_monitor_enabled,
            follow_locked_by_cursor_mode,
            s,
            palette,
            cx,
            |c| c.portable.follow_cursor_monitor = !c.portable.follow_cursor_monitor,
        );
        (popup_pos_card, follow_monitor_card)
    }

    /// Renders the two-column edge capsule blur behavior and expand trigger cards.
    fn render_capsule_blur_and_trigger_row(
        &self,
        cfg: &AppConfig,
        s: f32,
        bold: gpui_kit::FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let full_seg_spec = SegmentedTrackSpec {
            pill_pad_y: 3.5,
            pill_pad_x: 7.0,
            ..SegmentedTrackSpec::settings_full_width(s)
        };
        let capsule_supported = self.cached_capabilities.edge_capsule_docking;
        let effective_blur = cfg.effective_blur_behavior(&self.cached_capabilities);
        let rt_blur = Rc::clone(&self.runtime);
        let blur_title = if capsule_supported {
            cbx_runtime::t!("settings.general.blur_behavior").into_owned()
        } else {
            format!(
                "{} · {}",
                cbx_runtime::t!("settings.general.blur_behavior"),
                cbx_runtime::t!("settings.general.wayland_autohide_badge")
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
                        cbx_runtime::t!("settings.general.blur_capsule_short").into_owned(),
                        effective_blur == WindowBlurBehavior::DockRightCapsule,
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_blur);
                            move |_, _, _, cx| {
                                if capsule_supported {
                                    rt.update_config(|c| {
                                        c.portable.blur_behavior =
                                            WindowBlurBehavior::DockRightCapsule;
                                    });
                                    cx.notify();
                                }
                            }
                        })) as SegmentClickHandler,
                    ),
                    (
                        cbx_runtime::t!("settings.general.blur_autohide_short").into_owned(),
                        effective_blur == WindowBlurBehavior::AutoHide,
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_blur.update_config(|c| {
                                c.portable.blur_behavior = WindowBlurBehavior::AutoHide;
                            });
                            cx.notify();
                        })) as SegmentClickHandler,
                    ),
                ],
                palette,
            ),
            s,
            palette,
        );

        let expand_card = vertical_seg_subcard(
            &cbx_runtime::t!("settings.general.capsule_trigger"),
            self.config_enum_segmented(
                "capsule-expand-seg",
                full_seg_spec,
                bold,
                palette,
                cfg.portable.capsule_expand_trigger,
                [
                    (
                        cbx_runtime::t!("settings.general.capsule_trigger_hover").into_owned(),
                        CapsuleExpandTrigger::Hover,
                    ),
                    (
                        cbx_runtime::t!("settings.general.capsule_trigger_click").into_owned(),
                        CapsuleExpandTrigger::Click,
                    ),
                ],
                |c, trig| c.portable.capsule_expand_trigger = trig,
                cx,
            ),
            s,
            palette,
        );
        two_col_row(blur_card, expand_card, 8.0, s)
    }

    /// Renders the pin default opacity selector card and pin behavior switch row.
    fn render_pin_opacity_and_switch_rows(
        &self,
        cfg: &AppConfig,
        s: f32,
        bold: gpui_kit::FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> (AnyElement, AnyElement) {
        let opacity_spec = SegmentedTrackSpec {
            pill_pad_y: 3.5,
            pill_pad_x: 7.0,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let pin_opacity_card = bento_horizontal_card(
            &cbx_runtime::t!("settings.general.pin_default_opacity"),
            None,
            Some(&cbx_runtime::t!("settings.general.pin_default_opacity_sub")),
            self.config_enum_segmented(
                "pin-opacity-seg",
                opacity_spec,
                bold,
                palette,
                cfg.portable.pin_default_opacity_percent,
                AppConfig::PIN_OPACITY_PRESETS
                    .iter()
                    .copied()
                    .map(|pct| (format!("{pct}%"), pct)),
                |c, pct| c.portable.pin_default_opacity_percent = pct,
                cx,
            ),
            SettingsTypography::CARD_PAD_Y,
            12.0,
            11.0,
            s,
            palette,
        );

        let pin_sw_row = two_col_row(
            self.config_switch_card(
                "toggle-pin-dblclick",
                &cbx_runtime::t!("settings.general.pin_dblclick_close"),
                &cbx_runtime::t!("settings.general.pin_dblclick_short_sub"),
                cfg.portable.pin_double_click_close,
                false,
                s,
                palette,
                cx,
                |c| c.portable.pin_double_click_close = !c.portable.pin_double_click_close,
            ),
            self.config_switch_card(
                "toggle-pin-hide-panel",
                &cbx_runtime::t!("settings.general.pin_hide_short_label"),
                &cbx_runtime::t!("settings.general.pin_hide_short_sub"),
                cfg.portable.pin_hide_panel_after_pin,
                false,
                s,
                palette,
                cx,
                |c| c.portable.pin_hide_panel_after_pin = !c.portable.pin_hide_panel_after_pin,
            ),
            8.0,
            s,
        );
        (pin_opacity_card, pin_sw_row)
    }
}

fn format_collapse_delay_label(ms: u64) -> String {
    format!("{ms}ms")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use cbx_model::SettingsTab;
    use gpui_kit::{AppContext, Modifiers, TestAppContext, VisualTestContext, px, size};

    use crate::headless_ui_tests::{click_debug_selector, redraw_headless};
    use crate::shell::AppWorkspaceView;
    use cbx_runtime::test_support::{
        IsolatedTestDir, acquire_headless_ui_test_lock, build_test_runtime,
    };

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

    #[gpui_kit::test]
    fn window_sticker_settings_switches_screen_center_and_follow_cursor_monitor(
        cx: &mut TestAppContext,
    ) {
        let _serial_guard = acquire_headless_ui_test_lock();
        let dir = IsolatedTestDir::new("window_sticker_popup_monitor");
        let Some(runtime) = build_test_runtime(&dir) else {
            return;
        };

        cx.update(gpui_kit::init);
        let ws_slot: Rc<RefCell<Option<gpui_kit::Entity<AppWorkspaceView>>>> =
            Rc::new(RefCell::new(None));
        let ws_capture = Rc::clone(&ws_slot);
        let rt = Rc::clone(&runtime);
        let handle = cx.open_window(size(px(820.0), px(560.0)), move |window, cx| {
            let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt, window, cx));
            *ws_capture.borrow_mut() = Some(view.clone());
            cbx_ui_primitives::BorderlessWindowRoot::new(view, window, cx)
        });
        let Some(workspace) = ws_slot.borrow_mut().take() else {
            return;
        };

        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        vcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_settings(Some(SettingsTab::WindowSticker), window, cx);
            });
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();

        // All five popup-position segments (`AutoEdge`, `ScreenCenter`, `FollowCursor`,
        // `FollowCaret`, `RememberLast`) and the `follow_cursor_monitor` switch render cleanly.
        for sel in [
            "popup-pos-seg-0",
            "popup-pos-seg-1",
            "popup-pos-seg-2",
            "popup-pos-seg-3",
            "popup-pos-seg-4",
        ] {
            assert!(
                vcx.debug_bounds(sel).is_some(),
                "missing popup position pill `{sel}`"
            );
        }
        assert!(vcx.debug_bounds("toggle-follow-cursor-monitor").is_some());
        assert_eq!(
            runtime.snapshot_config().portable.popup_position,
            WindowPopupPosition::AutoEdge
        );
        assert!(runtime.snapshot_config().portable.follow_cursor_monitor);

        // Select `ScreenCenter` (`popup-pos-seg-1`) and verify config updates.
        click_debug_selector(&mut vcx, "popup-pos-seg-1", Modifiers::none());
        redraw_headless(&mut vcx);
        assert_eq!(
            runtime.snapshot_config().portable.popup_position,
            WindowPopupPosition::ScreenCenter
        );

        // Toggle `follow_cursor_monitor` off and verify user intent is persisted.
        click_debug_selector(&mut vcx, "toggle-follow-cursor-monitor", Modifiers::none());
        redraw_headless(&mut vcx);
        assert!(!runtime.snapshot_config().portable.follow_cursor_monitor);

        // Switching to `FollowCursor` (`popup-pos-seg-2`) locks the toggle visually without
        // overwriting the user's explicit `follow_cursor_monitor = false` preference.
        click_debug_selector(&mut vcx, "popup-pos-seg-2", Modifiers::none());
        redraw_headless(&mut vcx);
        assert_eq!(
            runtime.snapshot_config().portable.popup_position,
            WindowPopupPosition::FollowCursor
        );
        click_debug_selector(&mut vcx, "toggle-follow-cursor-monitor", Modifiers::none());
        redraw_headless(&mut vcx);
        assert!(!runtime.snapshot_config().portable.follow_cursor_monitor);

        // Switching back to `ScreenCenter` and re-enabling `follow_cursor_monitor` restores `true`.
        click_debug_selector(&mut vcx, "popup-pos-seg-1", Modifiers::none());
        redraw_headless(&mut vcx);
        click_debug_selector(&mut vcx, "toggle-follow-cursor-monitor", Modifiers::none());
        redraw_headless(&mut vcx);
        assert!(runtime.snapshot_config().portable.follow_cursor_monitor);

        runtime.shutdown_gracefully();
        runtime.engine.shutdown();
    }
}
