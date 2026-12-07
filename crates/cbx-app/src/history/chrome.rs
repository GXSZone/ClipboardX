//! Top search toolbar, filter tab strip, software update banner, status/multi-select footer bar,
//! and transient undoable Toast overlay for [`HistoryPanel`].

use std::rc::Rc;
use std::time::Duration;

use cbx_model::FilterTab;
use cbx_ui_primitives::{
    AppIcon, KitIcon, ThemePalette, app_icon, input_shield, is_blind_dragging, kit_icon, lerp_f32,
    reset_blind_drag_click_guard, spx, was_blind_drag_consumed,
};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, Hsla, MouseButton, SharedString, Window, div,
    px,
};

use crate::focus_driver::focus_text_input;
use crate::runtime::UpdateStatus;

use super::{HistoryPanel, PanelRequest, TAB_HOVER_DWELL_MS};

pub(super) struct PanelChromeCtx<'a> {
    pub(super) palette: &'a ThemePalette,
    pub(super) drawer_open: f32,
    pub(super) extra_chrome_opacity: f32,
    pub(super) slim_visual: bool,
    pub(super) is_accounts: bool,
    pub(super) vault_unlocked: bool,
    pub(super) is_paused: bool,
    pub(super) mask_sensitive: bool,
    pub(super) has_update_badge: bool,
    pub(super) ui_scale: f32,
}

impl HistoryPanel {
    pub(super) fn render_top_bar(
        &self,
        ctx: &PanelChromeCtx<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let palette = ctx.palette;
        let drawer_open = ctx.drawer_open;
        let slim_visual = ctx.slim_visual;
        let is_accounts = ctx.is_accounts;
        let ui_scale = ctx.ui_scale;
        let has_update_badge = ctx.has_update_badge;
        let window_pinned = self.window_pinned;
        div()
            .w_full()
            .pt(px(10.0))
            .pb(px(6.0))
            .pl(px(lerp_f32(10.0, 14.0, drawer_open)))
            .pr(px(lerp_f32(10.0, 12.0, drawer_open)))
            .flex()
            .items_center()
            .gap(px(lerp_f32(6.0, 8.0, drawer_open)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(spx(ui_scale, 26.0)))
                    .rounded(px(8.0))
                    .bg(palette.bg_input)
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(app_icon(
                        AppIcon::Search,
                        spx(ui_scale, lerp_f32(12.0, 13.0, drawer_open)),
                        palette.text_muted,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(spx(ui_scale, 11.5)))
                            .line_height(px(spx(ui_scale, 15.0)))
                            .child(input_shield(
                                "history-search-shield",
                                Input::new(&self.search_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .cleanable(true)
                                    .text_size(px(spx(ui_scale, 11.5)))
                                    .into_any_element(),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(lerp_f32(2.0, 4.0, drawer_open)))
                    .flex_shrink_0()
                    .when(is_accounts, |el| {
                        el.child(clean_topbar_icon_btn(
                            "btn-new-account",
                            AppIcon::Plus,
                            palette.accent_blue,
                            Some(palette.accent_blue_soft),
                            palette,
                            drawer_open,
                            cx.listener(|this, _, window, cx| {
                                if this.is_slim {
                                    this.toggle_compact(window, cx);
                                }
                                if this.runtime.render_snapshot().vault_unlocked {
                                    this.vault_ui.open_new(window, cx);
                                    cx.notify();
                                } else {
                                    focus_text_input(
                                        &this.vault_ui.passphrase_input,
                                        None,
                                        window,
                                        cx,
                                    );
                                }
                            }),
                        ))
                    })
                    .child(pin_window_topbar_btn(
                        "btn-pin-window",
                        window_pinned,
                        palette,
                        drawer_open,
                        cx.listener(|this, _, _, _| {
                            (this.on_request)(PanelRequest::ToggleWindowPin);
                        }),
                    ))
                    .child(clean_topbar_icon_btn(
                        "btn-compact",
                        if slim_visual {
                            AppIcon::ExpandSidebar
                        } else {
                            AppIcon::CollapseSidebar
                        },
                        palette.text_secondary,
                        None,
                        palette,
                        drawer_open,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_compact(window, cx);
                        }),
                    ))
                    .when(!(slim_visual && is_accounts), |el| {
                        el.child(settings_topbar_icon_btn(
                            "btn-settings",
                            has_update_badge,
                            palette,
                            drawer_open,
                            cx.listener(|this, _, _, _| {
                                if this.runtime.update_status().has_actionable_update() {
                                    (this.on_request)(PanelRequest::OpenSettingsAbout);
                                } else {
                                    (this.on_request)(PanelRequest::OpenSettings);
                                }
                            }),
                        ))
                    })
                    .child(clean_topbar_icon_btn(
                        "btn-close",
                        AppIcon::Close,
                        palette.text_secondary,
                        None,
                        palette,
                        drawer_open,
                        cx.listener(|this, _, _, _| {
                            (this.on_request)(PanelRequest::HideWindow);
                        }),
                    )),
            )
            .into_any_element()
    }

    pub(super) fn render_filter_strip(
        &self,
        ctx: &PanelChromeCtx<'_>,
        count_text: String,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let palette = ctx.palette;
        let drawer_open = ctx.drawer_open;
        let extra_chrome_opacity = ctx.extra_chrome_opacity;
        let is_accounts = ctx.is_accounts;
        let ui_scale = ctx.ui_scale;
        let show_extra_chrome = extra_chrome_opacity > 0.01;
        div()
            .w_full()
            .overflow_hidden()
            .pt(px(2.0))
            .pb(px(lerp_f32(6.0, 8.0, drawer_open)))
            .px(px(lerp_f32(10.0, 14.0, drawer_open)))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(lerp_f32(2.0, 4.0, drawer_open)))
                    .children(FilterTab::ALL_FULL.iter().copied().filter_map(|tab| {
                        let is_extra_tab = !FilterTab::ALL_SLIM.contains(&tab);
                        if is_extra_tab && !show_extra_chrome {
                            return None;
                        }
                        let active = self.active_tab == tab;
                        let label = crate::t!(tab.i18n_key()).to_string();
                        let tab_opacity = if is_extra_tab {
                            extra_chrome_opacity
                        } else {
                            1.0
                        };

                        Some(
                            div()
                                .id(SharedString::from(format!("tab-{}", tab.i18n_key())))
                                .cursor_pointer()
                                .px(px(lerp_f32(8.0, 9.0, drawer_open)))
                                .py(px(3.0))
                                .rounded(px(7.0))
                                .opacity(tab_opacity)
                                .bg(if active {
                                    palette.bg_selected
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                                .flex()
                                .items_center()
                                .text_size(px(spx(ui_scale, 11.0)))
                                .line_height(px(spx(ui_scale, 14.0)))
                                .font_weight(if active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if active {
                                    palette.accent_blue
                                } else {
                                    palette.text_muted
                                })
                                .on_hover(cx.listener(move |this, entered: &bool, _, cx| {
                                    if !*entered {
                                        this.hover_tab_task = None;
                                        return;
                                    }
                                    if !is_blind_dragging()
                                        && this.active_tab != tab
                                        && !this.is_editing_inline()
                                    {
                                        this.hover_tab_task =
                                            Some(cx.spawn(async move |weak, cx| {
                                                cx.background_executor()
                                                    .timer(Duration::from_millis(
                                                        TAB_HOVER_DWELL_MS,
                                                    ))
                                                    .await;
                                                let _ = weak.update(cx, |panel, cx| {
                                                    if !is_blind_dragging()
                                                        && !panel.is_editing_inline()
                                                    {
                                                        panel.switch_filter_tab(tab, cx);
                                                    }
                                                });
                                            }));
                                    }
                                }))
                                .on_mouse_down(MouseButton::Left, |_, _, _| {
                                    reset_blind_drag_click_guard();
                                })
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        if !is_blind_dragging() && !was_blind_drag_consumed() {
                                            this.hover_tab_task = None;
                                            this.switch_filter_tab(tab, cx);
                                        }
                                    }),
                                )
                                .child(label),
                        )
                    })),
            )
            .child(div().id("filter-drag-spacer").flex_1().h_full())
            .when(show_extra_chrome, |el| {
                let active_group_name = self.active_group.and_then(|gid| {
                    self.groups
                        .iter()
                        .find(|g| g.id == gid)
                        .map(|g| g.name.clone())
                });
                let group_btn_label = match &active_group_name {
                    Some(name) => crate::t!("groups.filter_active", name = name).to_string(),
                    None => crate::t!("groups.filter_btn").to_string(),
                };
                let group_active = active_group_name.is_some() || self.group_popover_open;

                el.child(
                    div()
                        .flex_shrink_0()
                        .opacity(extra_chrome_opacity)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .when(!is_accounts, |row| {
                            row.child(
                                div()
                                    .id("filter-group-dropdown-btn")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(2.5))
                                    .rounded(px(6.0))
                                    .bg(if group_active {
                                        palette.accent_blue_soft
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .hover(|s| {
                                        if group_active {
                                            s
                                        } else {
                                            s.bg(palette.bg_hover)
                                        }
                                    })
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(if group_active {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if group_active {
                                        palette.accent_blue
                                    } else {
                                        palette.text_muted
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                                        reset_blind_drag_click_guard();
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.context_menu = None;
                                            this.group_popover_open = !this.group_popover_open;
                                            cx.notify();
                                        }
                                    }))
                                    .child(group_btn_label),
                            )
                        })
                        .child(
                            div()
                                .id("filter-count-drag")
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .text_color(palette.text_muted)
                                .child(count_text),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_update_banner(
        &self,
        slim_visual: bool,
        palette: &ThemePalette,
    ) -> Option<AnyElement> {
        let update_state = self.runtime.update_status();
        if self.runtime.is_update_banner_dismissed() {
            return None;
        }
        let info = update_state.release_info()?.clone();
        let update_is_ready = matches!(update_state, UpdateStatus::ReadyToRestart { .. });
        let update_is_downloading = matches!(update_state, UpdateStatus::Downloading(_));

        let banner_bg = if update_is_ready {
            palette.accent_blue_soft
        } else {
            palette.accent_green_soft
        };
        let accent_fg = if update_is_ready {
            palette.accent_blue
        } else {
            palette.accent_green
        };
        let title_str = if update_is_ready {
            crate::t!("settings.about.banner_ready", version = info.version).to_string()
        } else if update_is_downloading {
            crate::t!("settings.about.banner_downloading", version = info.version).to_string()
        } else {
            crate::t!("settings.about.banner_available", version = info.version).to_string()
        };
        let summary_opt = if slim_visual || update_is_ready || update_is_downloading {
            None
        } else {
            info.headline_note()
        };
        let cta_label = if update_is_ready {
            crate::t!("settings.about.banner_restart_btn").to_string()
        } else {
            crate::t!("settings.about.banner_view_btn").to_string()
        };
        let rt_dismiss = Rc::clone(&self.runtime);
        let rt_apply = Rc::clone(&self.runtime);
        let on_req_banner = Rc::clone(&self.on_request);
        let on_req_cta = Rc::clone(&self.on_request);

        Some(
            div()
                .w_full()
                .px(px(if slim_visual { 8.0 } else { 12.0 }))
                .pb(px(6.0))
                .child(
                    div()
                        .id("main-update-banner")
                        .w_full()
                        .h(px(28.0))
                        .pl(px(10.0))
                        .pr(px(6.0))
                        .rounded(px(7.0))
                        .bg(banner_bg)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            reset_blind_drag_click_guard();
                        })
                        .on_click(move |_, _, _| {
                            if !was_blind_drag_consumed() {
                                (on_req_banner)(PanelRequest::OpenSettingsAbout);
                            }
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(app_icon(AppIcon::NewVer, 12.0, accent_fg))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(10.5))
                                        .line_height(px(14.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(accent_fg)
                                        .child(title_str),
                                )
                                .when_some(summary_opt, |row, summary| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(10.5))
                                            .line_height(px(14.0))
                                            .text_color(palette.text_muted)
                                            .child("·"),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(10.5))
                                            .line_height(px(14.0))
                                            .text_color(palette.text_secondary)
                                            .child(summary),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .id("main-update-banner-cta")
                                        .cursor_pointer()
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(5.0))
                                        .bg(accent_fg)
                                        .text_size(px(9.5))
                                        .line_height(px(13.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(palette.accent_on_primary)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            reset_blind_drag_click_guard();
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            if !was_blind_drag_consumed() {
                                                if update_is_ready {
                                                    if let Ok(outcome) =
                                                        rt_apply.apply_staged_update()
                                                        && outcome.should_exit_current_process()
                                                    {
                                                        cx.quit();
                                                    }
                                                } else {
                                                    (on_req_cta)(PanelRequest::OpenSettingsAbout);
                                                }
                                            }
                                        })
                                        .child(cta_label),
                                )
                                .child(
                                    div()
                                        .id("main-update-banner-dismiss")
                                        .cursor_pointer()
                                        .size(px(18.0))
                                        .rounded(px(4.0))
                                        .hover(|s| s.bg(palette.bg_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            reset_blind_drag_click_guard();
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            if !was_blind_drag_consumed() {
                                                rt_dismiss.dismiss_update_banner();
                                            }
                                        })
                                        .child(app_icon(AppIcon::Close, 9.0, palette.text_muted)),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_footer_bar(
        &self,
        ctx: &PanelChromeCtx<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let palette = ctx.palette;
        let drawer_open = ctx.drawer_open;
        let slim_visual = ctx.slim_visual;
        let is_accounts = ctx.is_accounts;
        let vault_unlocked = ctx.vault_unlocked;
        let is_paused = ctx.is_paused;
        if self.multi_selection.is_bar_active() {
            return self.render_multi_select_footer(drawer_open, slim_visual, palette, cx);
        }

        let footer_hint = if self.active_group.is_some() {
            crate::t!("groups.filter_active_hint").to_string()
        } else if is_accounts {
            crate::t!("footer.vault_hint").to_string()
        } else if slim_visual {
            crate::t!("footer.slim_hint").to_string()
        } else {
            crate::t!("footer.dual_hint").to_string()
        };

        let status_dot_color = if is_paused || (is_accounts && !vault_unlocked) {
            palette.accent_amber
        } else {
            palette.accent_green
        };
        let status_label = if is_paused {
            crate::t!("footer.paused").to_string()
        } else if is_accounts {
            crate::t!("footer.vault_encrypted").to_string()
        } else if slim_visual {
            crate::t!("footer.docked_right").to_string()
        } else {
            crate::t!("footer.encrypted_local").to_string()
        };

        div()
            .id("history-footer-drag")
            .w_full()
            .pt(px(2.0))
            .pb(px(8.0))
            .px(px(lerp_f32(12.0, 14.0, drawer_open)))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(footer_hint),
            )
            .child(
                div()
                    .id("footer-status-pill")
                    .when(is_paused, |el| el.cursor_pointer())
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_paused && !was_blind_drag_consumed() {
                            let _ = this.runtime.toggle_pause();
                            cx.notify();
                        }
                    }))
                    .child(div().size(px(6.0)).rounded(px(999.0)).bg(status_dot_color))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(palette.text_muted)
                            .child(status_label),
                    ),
            )
            .into_any_element()
    }

    /// Compact multi-select action bar shown in place of the status footer when `>= 2` items are selected.
    fn render_multi_select_footer(
        &self,
        drawer_open: f32,
        slim_visual: bool,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let count = self.multi_selection.len();
        let merge_nl_label = if slim_visual {
            crate::t!("multi_select.merge_newline_short").to_string()
        } else {
            crate::t!("multi_select.merge_newline").to_string()
        };
        let merge_sp_label = if slim_visual {
            crate::t!("multi_select.merge_space_short").to_string()
        } else {
            crate::t!("multi_select.merge_space").to_string()
        };

        div()
            .id("history-multi-footer")
            .w_full()
            .pt(px(2.0))
            .pb(px(7.0))
            .px(px(lerp_f32(10.0, 14.0, drawer_open)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(
                div()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .bg(palette.accent_blue_soft)
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.accent_blue)
                    .flex_shrink_0()
                    .child(crate::t!("multi_select.selected_count", count = count).to_string()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("multi-merge-newline-btn")
                            .cursor_pointer()
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .bg(palette.accent_blue)
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_on_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.execute_multi_merge_paste("\n", cx);
                            }))
                            .child(merge_nl_label),
                    )
                    .child(
                        div()
                            .id("multi-merge-space-btn")
                            .cursor_pointer()
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.execute_multi_merge_paste(" ", cx);
                            }))
                            .child(merge_sp_label),
                    )
                    .child(
                        div()
                            .id("multi-batch-delete-btn")
                            .cursor_pointer()
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_red)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.delete_multi_selected_with_undo(cx);
                            }))
                            .child(crate::t!("multi_select.batch_delete").to_string()),
                    )
                    .child(
                        div()
                            .id("multi-cancel-btn")
                            .cursor_pointer()
                            .px(px(6.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(palette.text_muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.multi_selection.clear();
                                cx.notify();
                            }))
                            .child(crate::t!("multi_select.cancel").to_string()),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_toast_banner(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let banner = self.toast_banner.as_ref()?;
        let ttl = if banner.undoable {
            Duration::from_secs(30)
        } else {
            Duration::from_millis(3800)
        };
        if banner.shown_at.elapsed() >= ttl {
            return None;
        }
        let undoable = banner.undoable;
        let toast_text = banner.message.clone();
        Some(
            div()
                .id("history-toast-banner")
                .occlude()
                .cursor_pointer()
                .absolute()
                .bottom(px(30.0))
                .left(px(12.0))
                .right(px(12.0))
                .rounded(px(8.0))
                .bg(palette.bg_elevated)
                .shadow(palette.window_shadows())
                .px(px(10.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toast_banner = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().size(px(6.0)).flex_shrink_0().rounded(px(999.0)).bg(
                            if undoable {
                                palette.accent_blue
                            } else {
                                palette.accent_amber
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(toast_text),
                        ),
                )
                .when(undoable, |el| {
                    el.child(
                        div()
                            .id("history-toast-undo-btn")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(palette.accent_blue)
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.accent_on_primary)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.undo_last_delete(cx);
                            }))
                            .child(crate::t!("toast.undo_btn").to_string()),
                    )
                })
                .into_any_element(),
        )
    }
}

fn pin_window_topbar_btn(
    id: &'static str,
    pinned: bool,
    palette: &ThemePalette,
    drawer_open: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let box_sz = lerp_f32(24.0, 26.0, drawer_open);
    let ic_sz = lerp_f32(12.0, 13.0, drawer_open);
    let fg = if pinned {
        palette.accent_blue
    } else {
        palette.text_secondary
    };
    let bg = if pinned {
        palette.accent_blue_soft
    } else {
        gpui_kit::transparent_black()
    };
    div()
        .id(id)
        .cursor_pointer()
        .size(px(box_sz))
        .flex_shrink_0()
        .rounded(px(7.0))
        .bg(bg)
        .hover(|s| s.bg(palette.bg_hover))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(kit_icon(KitIcon::Pin, ic_sz, fg))
        .into_any_element()
}

fn settings_topbar_icon_btn(
    id: &'static str,
    show_update_dot: bool,
    palette: &ThemePalette,
    drawer_open: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let box_sz = lerp_f32(24.0, 26.0, drawer_open);
    let ic_sz = lerp_f32(12.0, 13.0, drawer_open);
    div()
        .id(id)
        .relative()
        .cursor_pointer()
        .size(px(box_sz))
        .flex_shrink_0()
        .rounded(px(7.0))
        .hover(|s| s.bg(palette.bg_hover))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(app_icon(AppIcon::Settings, ic_sz, palette.text_secondary))
        .when(show_update_dot, |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(3.0))
                    .right(px(3.0))
                    .size(px(6.0))
                    .rounded(px(999.0))
                    .bg(palette.accent_green),
            )
        })
        .into_any_element()
}

fn clean_topbar_icon_btn(
    id: &'static str,
    icon: AppIcon,
    fg: Hsla,
    bg_opt: Option<Hsla>,
    palette: &ThemePalette,
    drawer_open: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let box_sz = lerp_f32(24.0, 26.0, drawer_open);
    let ic_sz = lerp_f32(12.0, 13.0, drawer_open);
    div()
        .id(id)
        .cursor_pointer()
        .size(px(box_sz))
        .flex_shrink_0()
        .rounded(px(7.0))
        .bg(bg_opt.unwrap_or_else(gpui_kit::transparent_black))
        .hover(|s| s.bg(palette.bg_hover))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(app_icon(icon, ic_sz, fg))
        .into_any_element()
}
