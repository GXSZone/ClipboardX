//! Root `Render` implementation for [`SettingsView`]: lays out the navigation rail, the L1 content
//! island for the active page, and the shared close/feedback chrome.
//!
//! Moved verbatim from `settings/mod.rs`; behavior is unchanged.

use super::*;

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.sync_sensitive_inputs_for_tab(window, cx);
        if self.hotkeys.recording_hotkey.is_some() && !window.is_window_active() {
            self.stop_hotkey_recording();
        }
        let palette = match self.glass_fill_alpha {
            Some(a) => self.palette.glass_layered(a),
            None => self.palette.clone(),
        };
        let cfg = self.host.config().snapshot_config();
        let s = cfg.ui_scale_factor();

        let sidebar = self.render_sidebar(&cfg, &palette, cx);

        let right_island: AnyElement = if self.active_tab == SettingsTab::AboutUpdates
            && self.release_notes_expanded
        {
            self.render_full_island_release_notes(&cfg, &palette, cx)
        } else if self.active_tab == SettingsTab::AboutUpdates && self.credits_expanded {
            self.render_full_island_credits(&cfg, &palette, cx)
        } else {
            let title = cbx_config::t!(self.active_tab.i18n_key()).into_owned();
            let subtitle = cbx_config::t!(self.active_tab.subtitle_i18n_key()).into_owned();
            let content = match self.active_tab {
                SettingsTab::GeneralPaste => self.render_general(&cfg, &palette, cx),
                SettingsTab::WindowSticker => self.render_window_sticker(&cfg, &palette, cx),
                SettingsTab::Hotkeys => self.render_hotkeys(&cfg, &palette, cx),
                SettingsTab::AppearanceTheme => self.render_appearance(&cfg, &palette, cx),
                SettingsTab::AccountVault => self.render_account_vault(&cfg, &palette, cx),
                SettingsTab::PrivacyFilter => self.render_privacy_filter(&cfg, &palette, cx),
                SettingsTab::StorageBackup => self.render_storage_backup(&cfg, &palette, cx),
                SettingsTab::OcrPlugins => self.render_ocr_plugins(&cfg, &palette, cx),
                SettingsTab::AboutUpdates => self.render_about_updates(&cfg, &palette, cx),
            };

            div()
                .id("settings-content-island")
                .debug_selector(|| "settings-content-island".to_owned())
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .rounded(px(spx(s, LayoutSpec::RIGHT_SURFACE_RADIUS)))
                .bg(palette.bg_surface)
                .pt(px(spx(s, 14.0)))
                .pb(px(spx(s, 14.0)))
                .px(px(spx(s, 16.0)))
                .flex()
                .flex_col()
                .gap(px(spx(s, 10.0)))
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(spx(s, 8.0)))
                        .child(
                            div()
                                .id("settings-header-drag-title")
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(spx(s, SettingsTypography::TITLE_SUBTITLE_GAP)))
                                .child(
                                    div()
                                        .text_size(px(spx(s, SettingsTypography::PAGE_TITLE_PX)))
                                        .line_height(px(spx(s, SettingsTypography::PAGE_TITLE_LH)))
                                        .font_weight(SettingsTypography::PAGE_TITLE_WEIGHT)
                                        .text_color(palette.text_primary)
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(spx(s, SettingsTypography::PAGE_SUBTITLE_PX)))
                                        .line_height(px(spx(
                                            s,
                                            SettingsTypography::PAGE_SUBTITLE_LH,
                                        )))
                                        .text_color(palette.text_tertiary)
                                        .truncate()
                                        .child(subtitle),
                                ),
                        )
                        .child(settings_close_button(
                            "settings-back-btn",
                            s,
                            true,
                            &palette,
                            cx.listener(|this, _, window, cx| {
                                this.close_settings(window, cx);
                            }),
                        )),
                )
                .child(
                    div()
                        .id("settings-content-scroll")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_y_scroll()
                        .child(div().w_full().child(content)),
                )
                .when_some(self.feedback_toast.clone(), |el, (msg, is_err)| {
                    let (pill_bg, pill_fg, icon_el) = if is_err {
                        (
                            palette.accent_red_soft,
                            palette.accent_red,
                            kit_icon(KitIcon::CircleAlert, spx(s, 12.5), palette.accent_red),
                        )
                    } else {
                        (
                            palette.accent_green_soft,
                            palette.accent_green_ink,
                            kit_icon(KitIcon::Check, spx(s, 12.5), palette.accent_green),
                        )
                    };
                    el.child(
                        div()
                            .id("settings-feedback-toast")
                            .debug_selector(|| "settings-feedback-toast".to_owned())
                            .occlude()
                            .cursor_pointer()
                            .absolute()
                            .bottom(px(spx(s, 12.0)))
                            .left(px(spx(s, 16.0)))
                            .right(px(spx(s, 16.0)))
                            .rounded(px(spx(s, 9.0)))
                            .bg(pill_bg)
                            .shadow(palette.modal_menu_shadows())
                            .py(px(spx(s, 7.0)))
                            .px(px(spx(s, 11.0)))
                            .flex()
                            .items_center()
                            .gap(px(spx(s, 7.0)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                reset_blind_drag_click_guard();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    this.feedback_toast = None;
                                    cx.notify();
                                }
                            }))
                            .child(div().flex_shrink_0().child(icon_el))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(spx(s, 10.5)))
                                    .line_height(px(spx(s, 14.5)))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pill_fg)
                                    .truncate()
                                    .child(msg),
                            ),
                    )
                })
                .into_any_element()
        };

        div()
            .id("settings-root")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_capture_key_down))
            .size_full()
            .rounded(px(LayoutSpec::WINDOW_RADIUS))
            .when(self.glass_fill_alpha.is_none(), |el| {
                el.bg(palette.bg_window)
            })
            .font_family(ui_font_family())
            .text_color(palette.text_primary)
            .p(px(spx(s, 12.0)))
            .flex()
            .gap(px(spx(s, 12.0)))
            .overflow_hidden()
            .child(sidebar)
            .child(right_island)
    }
}
