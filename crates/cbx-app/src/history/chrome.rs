//! Top search toolbar, unified 8-tab spring filter track, software update banner,
//! status/keycap footer bar, and transient undoable Toast overlay for [`HistoryPanel`].

use std::rc::Rc;
use std::time::Duration;

use cbx_model::{FilterTab, VaultUnlockPolicy};
use cbx_ui_primitives::{
    AppIcon, KeycapTone, KitIcon, ThemePalette, app_icon, brand_app_icon, input_shield,
    inter_font_family, is_blind_dragging, keycap_pill, kit_icon, lerp_f32,
    reset_blind_drag_click_guard, spx, was_blind_drag_consumed,
};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, Hsla, MouseButton, SharedString, Window, div,
    px, relative,
};

use crate::focus_driver::focus_text_input;
use crate::platform_bridge::{primary_modifier_is_command, ui_weight_bold};
use crate::runtime::UpdateStatus;

use super::{HistoryPanel, PanelRequest, TAB_HOVER_DWELL_MS};

pub(super) struct PanelChromeCtx<'a> {
    pub(super) palette: &'a ThemePalette,
    pub(super) drawer_open: f32,
    pub(super) slim_visual: bool,
    pub(super) is_accounts: bool,
    pub(super) vault_unlocked: bool,
    pub(super) vault_policy: VaultUnlockPolicy,
    pub(super) vault_timeout_minutes: u32,
    pub(super) is_paused: bool,
    pub(super) mask_sensitive: bool,
    pub(super) is_compact_single_line: bool,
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
        let vault_unlocked = ctx.vault_unlocked;
        let is_paused = ctx.is_paused;
        let ui_scale = ctx.ui_scale;
        let has_update_badge = ctx.has_update_badge;

        let bar_h = spx(ui_scale, lerp_f32(30.0, 32.0, drawer_open));
        let bar_gap = spx(ui_scale, lerp_f32(6.0, 8.0, drawer_open));
        let brand_sz = spx(ui_scale, lerp_f32(22.0, 24.0, drawer_open));
        let search_r = spx(ui_scale, lerp_f32(8.0, 9.0, drawer_open));
        let search_pl = spx(ui_scale, lerp_f32(9.0, 10.0, drawer_open));
        let search_pr = spx(ui_scale, lerp_f32(8.0, 10.0, drawer_open));
        let search_gap = spx(ui_scale, lerp_f32(6.0, 7.0, drawer_open));
        let search_icon_sz = spx(ui_scale, lerp_f32(12.0, 13.0, drawer_open));
        let search_font_sz = spx(ui_scale, lerp_f32(11.0, 11.5, drawer_open));
        let search_line_h = spx(ui_scale, lerp_f32(15.0, 16.0, drawer_open));

        let has_query = !self.search_query.trim().is_empty();
        let search_icon_fg = if has_query {
            palette.accent_blue
        } else {
            palette.text_placeholder
        };
        let search_keycap = if primary_modifier_is_command() {
            "⌘F"
        } else {
            "^F"
        };

        let group_active = self.active_group.is_some() || self.group_popover_open;
        let ctrl_box_sz = spx(ui_scale, lerp_f32(30.0, 32.0, drawer_open));

        div()
            .w_full()
            .h(px(bar_h))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(bar_gap))
            .child(brand_app_icon(brand_sz))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(bar_h))
                    .rounded(px(search_r))
                    .bg(palette.bg_recessed)
                    .pl(px(search_pl))
                    .pr(px(search_pr))
                    .flex()
                    .items_center()
                    .gap(px(search_gap))
                    .child(app_icon(AppIcon::Search, search_icon_sz, search_icon_fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(search_font_sz))
                            .line_height(px(search_line_h))
                            .child(input_shield(
                                "history-search-shield",
                                Input::new(&self.search_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .cleanable(true)
                                    .text_size(px(search_font_sz))
                                    .into_any_element(),
                            )),
                    )
                    .when(!slim_visual && !has_query, |el| {
                        el.child(keycap_pill(
                            search_keycap,
                            KeycapTone::Default,
                            9.5,
                            ui_scale,
                            palette,
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, lerp_f32(4.0, 5.0, drawer_open))))
                    .flex_shrink_0()
                    .when(!is_accounts, |el| {
                        let q_snap = self.runtime.paste_queue_snapshot();
                        let recording = q_snap.capture_recording;
                        let (q_bg, q_fg) = if recording {
                            (palette.accent_amber_soft, palette.accent_amber_ink)
                        } else if q_snap.has_pending_items() {
                            (palette.accent_blue_soft, palette.accent_blue)
                        } else {
                            (palette.bg_recessed, palette.text_secondary)
                        };
                        let icon_node = div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(app_icon(
                                AppIcon::Paste,
                                spx(ui_scale, if slim_visual { 12.5 } else { 13.5 }),
                                q_fg,
                            ))
                            .child(
                                div()
                                    .absolute()
                                    .top(px(spx(ui_scale, -2.0)))
                                    .right(px(spx(ui_scale, -2.5)))
                                    .size(px(spx(ui_scale, 5.0)))
                                    .rounded(px(999.0))
                                    .bg(if recording {
                                        palette.accent_amber
                                    } else if q_snap.has_pending_items() {
                                        palette.accent_blue
                                    } else {
                                        palette.text_placeholder
                                    }),
                            )
                            .into_any_element();
                        el.child(recessed_topbar_btn(
                            "topbar-queue-record-btn",
                            ctrl_box_sz,
                            spx(ui_scale, 8.0),
                            q_bg,
                            palette,
                            icon_node,
                            cx.listener(|this, _, _, cx| {
                                let _ = this.runtime.toggle_sequential_queue_recording();
                                cx.notify();
                            }),
                        ))
                    })
                    .when(!slim_visual && !is_accounts, |el| {
                        let (pill_bg, pill_fg, status_text) = if is_paused {
                            (
                                palette.accent_amber_soft,
                                palette.accent_amber_ink,
                                crate::t!("footer.paused").to_string(),
                            )
                        } else {
                            (
                                palette.accent_green_soft,
                                palette.accent_green_ink,
                                crate::t!("topbar.listening_active").to_string(),
                            )
                        };
                        el.child(
                            div()
                                .id("topbar-listening-status-pill")
                                .cursor_pointer()
                                .h(px(ctrl_box_sz))
                                .px(px(spx(ui_scale, 9.0)))
                                .rounded(px(spx(ui_scale, 8.0)))
                                .bg(pill_bg)
                                .hover(|s| s.opacity(0.88))
                                .flex()
                                .items_center()
                                .gap(px(spx(ui_scale, 5.0)))
                                .on_mouse_down(MouseButton::Left, |_, _, _| {
                                    reset_blind_drag_click_guard();
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !was_blind_drag_consumed() {
                                        let _ = this.runtime.toggle_pause();
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    div()
                                        .size(px(spx(ui_scale, 6.0)))
                                        .rounded(px(999.0))
                                        .bg(pill_fg),
                                )
                                .child(
                                    div()
                                        .text_size(px(spx(ui_scale, 10.5)))
                                        .line_height(px(spx(ui_scale, 14.0)))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pill_fg)
                                        .child(status_text),
                                ),
                        )
                    })
                    .when(!slim_visual && is_accounts, |el| {
                        let (pill_bg, pill_fg, status_text) = if vault_unlocked {
                            (
                                palette.accent_green_soft,
                                palette.accent_green_ink,
                                crate::t!("vault.status_unlocked").to_string(),
                            )
                        } else {
                            (
                                palette.accent_amber_soft,
                                palette.accent_amber_ink,
                                crate::t!("vault.status_locked_pill").to_string(),
                            )
                        };
                        el.child(
                            div()
                                .id("topbar-vault-status-pill")
                                .when(vault_unlocked, |d| d.cursor_pointer())
                                .h(px(ctrl_box_sz))
                                .px(px(spx(ui_scale, 9.0)))
                                .rounded(px(spx(ui_scale, 8.0)))
                                .bg(pill_bg)
                                .flex()
                                .items_center()
                                .gap(px(spx(ui_scale, 5.0)))
                                .on_mouse_down(MouseButton::Left, |_, _, _| {
                                    reset_blind_drag_click_guard();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if vault_unlocked && !was_blind_drag_consumed() {
                                        this.lock_vault_now(window, cx);
                                    }
                                }))
                                .child(app_icon(AppIcon::Lock, spx(ui_scale, 11.0), pill_fg))
                                .child(
                                    div()
                                        .text_size(px(spx(ui_scale, 10.5)))
                                        .line_height(px(spx(ui_scale, 14.0)))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pill_fg)
                                        .child(status_text),
                                ),
                        )
                        .child(
                            div()
                                .id("btn-new-account")
                                .cursor_pointer()
                                .h(px(ctrl_box_sz))
                                .px(px(spx(ui_scale, 11.0)))
                                .rounded(px(spx(ui_scale, 8.0)))
                                .bg(palette.accent_blue)
                                .hover(|s| s.opacity(0.92))
                                .flex()
                                .items_center()
                                .gap(px(spx(ui_scale, 5.0)))
                                .on_mouse_down(MouseButton::Left, |_, _, _| {
                                    reset_blind_drag_click_guard();
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if !was_blind_drag_consumed() {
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
                                    }
                                }))
                                .child(app_icon(
                                    AppIcon::Plus,
                                    spx(ui_scale, 12.0),
                                    palette.accent_on_primary,
                                ))
                                .child(
                                    div()
                                        .text_size(px(spx(ui_scale, 11.0)))
                                        .line_height(px(spx(ui_scale, 15.0)))
                                        .font_weight(ui_weight_bold())
                                        .text_color(palette.accent_on_primary)
                                        .child(crate::t!("topbar.new_account").to_string()),
                                ),
                        )
                    })
                    .when(!is_accounts, |el| {
                        let q_snap = self.runtime.paste_queue_snapshot();
                        let recording = q_snap.capture_recording;
                        let (q_bg, q_fg) = if recording {
                            (palette.accent_amber_soft, palette.accent_amber_ink)
                        } else if q_snap.has_pending_items() {
                            (palette.accent_blue_soft, palette.accent_blue)
                        } else {
                            (palette.bg_recessed, palette.text_secondary)
                        };
                        let icon_node = div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(app_icon(
                                AppIcon::Paste,
                                spx(ui_scale, if slim_visual { 12.5 } else { 13.5 }),
                                q_fg,
                            ))
                            .child(
                                div()
                                    .absolute()
                                    .top(px(spx(ui_scale, -2.0)))
                                    .right(px(spx(ui_scale, -2.5)))
                                    .size(px(spx(ui_scale, 5.0)))
                                    .rounded(px(999.0))
                                    .bg(if recording {
                                        palette.accent_amber
                                    } else if q_snap.has_pending_items() {
                                        palette.accent_blue
                                    } else {
                                        palette.text_placeholder
                                    }),
                            )
                            .into_any_element();
                        el.child(recessed_topbar_btn(
                            "topbar-queue-record-btn",
                            ctrl_box_sz,
                            spx(ui_scale, 8.0),
                            q_bg,
                            palette,
                            icon_node,
                            cx.listener(|this, _, _, cx| {
                                let _ = this.runtime.toggle_sequential_queue_recording();
                                cx.notify();
                            }),
                        ))
                    })
                    .when(!slim_visual && !is_accounts, |el| {
                        let (g_bg, g_fg) = if group_active {
                            (palette.accent_blue_soft, palette.accent_blue)
                        } else {
                            (palette.bg_recessed, palette.text_secondary)
                        };
                        el.child(recessed_topbar_btn(
                            "filter-group-dropdown-btn",
                            ctrl_box_sz,
                            spx(ui_scale, 8.0),
                            g_bg,
                            palette,
                            kit_icon(KitIcon::Folder, spx(ui_scale, 14.0), g_fg),
                            cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                this.group_popover_open = !this.group_popover_open;
                                cx.notify();
                            }),
                        ))
                    })
                    .child(recessed_topbar_btn(
                        "btn-compact",
                        ctrl_box_sz,
                        spx(ui_scale, 8.0),
                        palette.bg_recessed,
                        palette,
                        app_icon(
                            if slim_visual {
                                AppIcon::ExpandSidebar
                            } else {
                                AppIcon::CollapseSidebar
                            },
                            spx(ui_scale, if slim_visual { 13.0 } else { 14.0 }),
                            palette.text_secondary,
                        ),
                        cx.listener(|this, _, window, cx| {
                            this.toggle_compact(window, cx);
                        }),
                    ))
                    .child(settings_topbar_icon_btn(
                        "btn-settings",
                        ctrl_box_sz,
                        spx(ui_scale, if slim_visual { 13.0 } else { 14.0 }),
                        has_update_badge,
                        palette,
                        cx.listener(|this, _, _, _| {
                            if this.runtime.update_status().has_actionable_update() {
                                (this.on_request)(PanelRequest::OpenSettingsAbout);
                            } else {
                                (this.on_request)(PanelRequest::OpenSettings);
                            }
                        }),
                    ))
                    .when(!slim_visual, |el| {
                        el.child(recessed_topbar_btn(
                            "btn-close",
                            ctrl_box_sz,
                            spx(ui_scale, 8.0),
                            palette.bg_recessed,
                            palette,
                            app_icon(AppIcon::Close, spx(ui_scale, 12.0), palette.text_muted),
                            cx.listener(|this, _, _, _| {
                                (this.on_request)(PanelRequest::HideWindow);
                            }),
                        ))
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_filter_strip(
        &self,
        ctx: &PanelChromeCtx<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let palette = ctx.palette;
        let drawer_open = ctx.drawer_open;
        let slim_visual = ctx.slim_visual;
        let ui_scale = ctx.ui_scale;

        let track_h = spx(ui_scale, lerp_f32(26.0, 28.0, drawer_open));
        let track_r = spx(ui_scale, lerp_f32(8.0, 9.0, drawer_open));
        let track_pad = spx(ui_scale, lerp_f32(2.0, 3.0, drawer_open));
        let item_gap = spx(ui_scale, lerp_f32(1.0, 2.0, drawer_open));
        let pill_r = spx(ui_scale, lerp_f32(6.0, 7.0, drawer_open));
        let font_sz = spx(ui_scale, if slim_visual { 9.5 } else { 11.0 });
        let line_h = spx(ui_scale, if slim_visual { 13.0 } else { 15.0 });

        let tab_count = FilterTab::ALL_FULL.len().max(1) as f32;
        let spring_moving = !self.tab_spring.is_settled();
        let spring_left_ratio =
            (self.tab_spring.position / tab_count).clamp(0.0, 1.0 - 1.0 / tab_count);
        let spring_w_ratio = 1.0 / tab_count;

        div()
            .w_full()
            .h(px(track_h))
            .flex_shrink_0()
            .rounded(px(track_r))
            .bg(palette.bg_surface)
            .p(px(track_pad))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .items_center()
                    .gap(px(item_gap))
                    .when(spring_moving, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(spring_left_ratio))
                                .w(relative(spring_w_ratio))
                                .rounded(px(pill_r))
                                .bg(palette.bg_subcard)
                                .shadow(palette.segmented_pill_shadows()),
                        )
                    })
                    .children(FilterTab::ALL_FULL.iter().copied().map(|tab| {
                        let active = self.active_tab == tab;
                        let label = crate::t!(tab.i18n_key()).to_string();
                        let show_static_pill = active && !spring_moving;
                        let pill_shadows = palette.segmented_pill_shadows();

                        div()
                            .id(SharedString::from(format!("tab-{}", tab.i18n_key())))
                            .cursor_pointer()
                            .flex_1()
                            .h_full()
                            .rounded(px(pill_r))
                            .bg(if show_static_pill {
                                palette.bg_subcard
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .when(show_static_pill, |el| el.shadow(pill_shadows))
                            .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(font_sz))
                            .line_height(px(line_h))
                            .font_weight(if active {
                                ui_weight_bold()
                            } else {
                                FontWeight::MEDIUM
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
                                    this.hover_tab_task = Some(cx.spawn(async move |weak, cx| {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(TAB_HOVER_DWELL_MS))
                                            .await;
                                        let _ = weak.update(cx, |panel, cx| {
                                            if !is_blind_dragging() && !panel.is_editing_inline() {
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
                            .child(label)
                    })),
            )
            .into_any_element()
    }

    pub(super) fn render_paste_queue_banner(
        &self,
        slim_visual: bool,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let snap = self.runtime.paste_queue_snapshot();
        if !snap.is_active() {
            return None;
        }

        let status_label = if snap.has_pending_items() {
            let (cur, total) = snap.badge_fraction();
            if snap.capture_recording && !slim_visual {
                format!(
                    "{} · {}",
                    crate::t!("queue.status_badge", current = cur, total = total),
                    crate::t!("queue.recording_badge", total = total)
                )
            } else {
                crate::t!("queue.status_badge", current = cur, total = total).into_owned()
            }
        } else {
            crate::t!("queue.recording_badge", total = snap.total).into_owned()
        };

        let rec_label = if snap.capture_recording {
            crate::t!("queue.stop_record").into_owned()
        } else {
            crate::t!("queue.start_record").into_owned()
        };
        let (rec_bg, rec_fg) = if snap.capture_recording {
            (palette.accent_amber_soft, palette.accent_amber_ink)
        } else {
            (palette.bg_subcard, palette.text_secondary)
        };
        let has_pending = snap.has_pending_items();

        Some(
            div()
                .id("history-paste-queue-banner")
                .debug_selector(|| "history-paste-queue-banner".to_owned())
                .w_full()
                .h(px(spx(ui_scale, 26.0)))
                .flex_shrink_0()
                .px(px(spx(ui_scale, 9.0)))
                .rounded(px(spx(ui_scale, 8.0)))
                .bg(palette.accent_blue_soft)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(spx(ui_scale, 6.0)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(spx(ui_scale, 5.5)))
                        .child(
                            div()
                                .size(px(spx(ui_scale, 6.0)))
                                .flex_shrink_0()
                                .rounded(px(999.0))
                                .bg(if snap.capture_recording {
                                    palette.accent_amber
                                } else {
                                    palette.accent_blue
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(inter_font_family())
                                .text_size(px(spx(ui_scale, 10.0)))
                                .line_height(px(spx(ui_scale, 13.5)))
                                .font_weight(ui_weight_bold())
                                .text_color(palette.accent_blue)
                                .child(status_label),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(spx(ui_scale, 4.0)))
                        .child(queue_banner_pill_btn(
                            "queue-banner-record-btn",
                            rec_label,
                            rec_bg,
                            rec_fg,
                            FontWeight::MEDIUM,
                            true,
                            ui_scale,
                            cx.listener(|this, _, _, cx| {
                                let _ = this.runtime.toggle_sequential_queue_recording();
                                cx.notify();
                            }),
                        ))
                        .child(queue_banner_pill_btn(
                            "queue-banner-advance-btn",
                            crate::t!("queue.advance_now").into_owned(),
                            palette.accent_blue,
                            palette.accent_on_primary,
                            ui_weight_bold(),
                            has_pending,
                            ui_scale,
                            cx.listener(move |this, _, _, _| {
                                if has_pending {
                                    (this.on_request)(PanelRequest::AdvancePasteQueue);
                                }
                            }),
                        ))
                        .child(queue_banner_pill_btn(
                            "queue-banner-clear-btn",
                            crate::t!("queue.clear_btn").into_owned(),
                            palette.bg_subcard,
                            palette.text_muted,
                            FontWeight::MEDIUM,
                            true,
                            ui_scale,
                            cx.listener(|this, _, _, cx| {
                                this.runtime.clear_sequential_paste_queue();
                                cx.notify();
                            }),
                        )),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_update_banner(
        &self,
        slim_visual: bool,
        ui_scale: f32,
        palette: &ThemePalette,
    ) -> Option<AnyElement> {
        let update_state = self.runtime.update_status();
        if self.runtime.is_update_banner_dismissed() {
            return None;
        }
        let info = update_state.release_info()?.clone();
        let update_is_ready = matches!(update_state, UpdateStatus::ReadyToRestart { .. });
        let update_is_downloading = matches!(update_state, UpdateStatus::Downloading(_));

        let title_str = if update_is_ready {
            crate::t!("settings.about.banner_ready", version = info.version).to_string()
        } else if update_is_downloading {
            crate::t!("settings.about.banner_downloading", version = info.version).to_string()
        } else {
            crate::t!("settings.about.banner_available", version = info.version).to_string()
        };
        let left_message = if !slim_visual
            && !update_is_ready
            && !update_is_downloading
            && let Some(summary) = info.headline_note()
        {
            format!("{title_str} · {summary}")
        } else {
            title_str
        };
        let cta_label = if update_is_ready {
            format!("{} →", crate::t!("settings.about.banner_restart_btn"))
        } else {
            format!("{} →", crate::t!("settings.about.banner_view_btn"))
        };

        let rt_apply = Rc::clone(&self.runtime);
        let on_req_banner = Rc::clone(&self.on_request);
        let on_req_cta = Rc::clone(&self.on_request);

        Some(
            div()
                .id("main-update-banner")
                .w_full()
                .h(px(spx(ui_scale, 26.0)))
                .flex_shrink_0()
                .px(px(spx(ui_scale, 10.0)))
                .rounded(px(spx(ui_scale, 8.0)))
                .bg(palette.accent_green_soft)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(spx(ui_scale, 8.0)))
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    reset_blind_drag_click_guard();
                })
                .on_click(move |_, _, _| {
                    if !was_blind_drag_consumed() {
                        (on_req_banner)(PanelRequest::OpenSettingsReleaseNotes);
                    }
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(spx(ui_scale, 10.5)))
                        .line_height(px(spx(ui_scale, 14.0)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_green_ink)
                        .child(left_message),
                )
                .child(
                    div()
                        .id("main-update-banner-cta")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .text_size(px(spx(ui_scale, 10.5)))
                        .line_height(px(spx(ui_scale, 14.0)))
                        .font_weight(ui_weight_bold())
                        .text_color(palette.accent_green_ink)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            reset_blind_drag_click_guard();
                            cx.stop_propagation();
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if !was_blind_drag_consumed() {
                                if update_is_ready {
                                    if let Ok(outcome) = rt_apply.apply_staged_update()
                                        && outcome.should_exit_current_process()
                                    {
                                        cx.quit();
                                    }
                                } else {
                                    (on_req_cta)(PanelRequest::OpenSettingsReleaseNotes);
                                }
                            }
                        })
                        .child(cta_label),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_footer_bar(
        &self,
        ctx: &PanelChromeCtx<'_>,
        count_text: String,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let palette = ctx.palette;
        let slim_visual = ctx.slim_visual;
        let is_accounts = ctx.is_accounts;
        let vault_unlocked = ctx.vault_unlocked;
        let is_paused = ctx.is_paused;
        let ui_scale = ctx.ui_scale;
        let use_cmd = primary_modifier_is_command();

        if slim_visual {
            let slim_left_hint = if is_accounts {
                if vault_unlocked {
                    match ctx.vault_policy {
                        VaultUnlockPolicy::PromptWithTimeout => {
                            let mins = ctx.vault_timeout_minutes.max(1);
                            crate::t!("footer.vault_unlocked_timeout", mins = mins).to_string()
                        }
                        VaultUnlockPolicy::OncePerSession
                        | VaultUnlockPolicy::TrustedDeviceNoPrompt => {
                            crate::t!("footer.vault_unlocked_session").to_string()
                        }
                    }
                } else {
                    crate::t!("footer.vault_hint").to_string()
                }
            } else if ctx.is_compact_single_line {
                let raw = crate::t!("footer.slim_compact_hint").to_string();
                if use_cmd {
                    raw
                } else {
                    raw.replace('⌘', "^")
                }
            } else {
                crate::t!("footer.slim_hint").to_string()
            };

            return div()
                .id("history-footer-drag")
                .w_full()
                .h(px(spx(ui_scale, 16.0)))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(spx(ui_scale, 6.0)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(spx(ui_scale, 4.0)))
                        .when(!is_accounts && !ctx.is_compact_single_line, |el| {
                            el.child(kit_icon(
                                KitIcon::CornerDownLeft,
                                spx(ui_scale, 9.0),
                                palette.text_muted,
                            ))
                        })
                        .when(is_accounts && vault_unlocked, |el| {
                            el.child(app_icon(
                                AppIcon::Lock,
                                spx(ui_scale, 9.5),
                                palette.accent_green_ink,
                            ))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(spx(ui_scale, 9.5)))
                                .line_height(px(spx(ui_scale, 13.0)))
                                .text_color(palette.text_muted)
                                .child(slim_left_hint),
                        ),
                )
                .child(
                    div()
                        .id("slim-footer-esc-pill")
                        .cursor_pointer()
                        .rounded(px(spx(ui_scale, 4.0)))
                        .bg(palette.bg_control_secondary)
                        .px(px(spx(ui_scale, 5.0)))
                        .py(px(spx(ui_scale, 1.5)))
                        .flex_shrink_0()
                        .font_family(inter_font_family())
                        .text_size(px(spx(ui_scale, 8.8)))
                        .line_height(px(spx(ui_scale, 11.5)))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_muted)
                        .on_click(cx.listener(|this, _, _, _| {
                            (this.on_request)(PanelRequest::HideWindow);
                        }))
                        .child("Esc"),
                )
                .into_any_element();
        }

        let left_status_text = if is_paused {
            format!("{count_text} · {}", crate::t!("footer.paused"))
        } else if let Some(gid) = self.active_group
            && let Some(group) = self.groups.iter().find(|g| g.id == gid)
        {
            format!(
                "{} · {count_text} · {}",
                group.name,
                crate::t!("groups.filter_active_hint")
            )
        } else if is_accounts {
            let vault_tail = if vault_unlocked {
                match ctx.vault_policy {
                    VaultUnlockPolicy::PromptWithTimeout => {
                        let mins = ctx.vault_timeout_minutes.max(1);
                        crate::t!("footer.vault_unlocked_timeout", mins = mins).to_string()
                    }
                    VaultUnlockPolicy::OncePerSession
                    | VaultUnlockPolicy::TrustedDeviceNoPrompt => {
                        crate::t!("footer.vault_unlocked_session").to_string()
                    }
                }
            } else {
                crate::t!("footer.encrypted_local").to_string()
            };
            format!("{count_text} · {vault_tail}")
        } else {
            format!("{count_text} · {}", crate::t!("footer.encrypted_local"))
        };

        let group_keycap = if use_cmd { "⌘K" } else { "^K" };

        div()
            .id("history-footer-drag")
            .w_full()
            .h(px(spx(ui_scale, 18.0)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(ui_scale, 8.0)))
            .child(
                div()
                    .id("footer-status-pill")
                    .when(is_paused, |el| el.cursor_pointer())
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 5.0)))
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_paused && !was_blind_drag_consumed() {
                            let _ = this.runtime.toggle_pause();
                            cx.notify();
                        }
                    }))
                    .when(is_paused, |el| {
                        el.child(
                            div()
                                .size(px(spx(ui_scale, 6.0)))
                                .rounded(px(999.0))
                                .bg(palette.accent_amber)
                                .flex_shrink_0(),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .text_color(palette.text_muted)
                            .child(left_status_text),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 8.0)))
                    .child(footer_keycap_hint(
                        "↵",
                        &crate::t!("footer.key_paste"),
                        ui_scale,
                        palette,
                    ))
                    .child(footer_keycap_hint(
                        "Space",
                        &crate::t!("footer.key_original"),
                        ui_scale,
                        palette,
                    ))
                    .child(footer_keycap_hint(
                        group_keycap,
                        &crate::t!("footer.key_group"),
                        ui_scale,
                        palette,
                    ))
                    .child(footer_keycap_hint(
                        "Esc",
                        &crate::t!("footer.key_dismiss"),
                        ui_scale,
                        palette,
                    )),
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
                .bottom(px(32.0))
                .left(px(12.0))
                .right(px(12.0))
                .rounded(px(10.0))
                .bg(palette.bg_window)
                .shadow(palette.popover_shadows())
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

fn footer_keycap_hint(key: &str, label: &str, ui_scale: f32, palette: &ThemePalette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(spx(ui_scale, 4.0)))
        .child(keycap_pill(
            key,
            KeycapTone::Default,
            9.5,
            ui_scale,
            palette,
        ))
        .child(
            div()
                .text_size(px(spx(ui_scale, 9.5)))
                .line_height(px(spx(ui_scale, 13.0)))
                .text_color(palette.text_muted)
                .child(label.to_owned()),
        )
        .into_any_element()
}

fn recessed_topbar_btn(
    id: &'static str,
    box_sz: f32,
    radius_px: f32,
    bg: Hsla,
    palette: &ThemePalette,
    icon_el: AnyElement,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .size(px(box_sz))
        .flex_shrink_0()
        .rounded(px(radius_px))
        .bg(bg)
        .hover(|s| s.bg(palette.bg_control_secondary))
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
        .child(icon_el)
        .into_any_element()
}

fn settings_topbar_icon_btn(
    id: &'static str,
    box_sz: f32,
    ic_sz: f32,
    show_update_dot: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .relative()
        .cursor_pointer()
        .size(px(box_sz))
        .flex_shrink_0()
        .rounded(px(8.0))
        .bg(palette.bg_recessed)
        .hover(|s| s.bg(palette.bg_control_secondary))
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
                    .top(px(4.0))
                    .right(px(4.0))
                    .size(px(6.0))
                    .rounded(px(999.0))
                    .bg(palette.accent_green),
            )
        })
        .into_any_element()
}

#[expect(
    clippy::too_many_arguments,
    reason = "queue banner pill button binds id, label, colors, weight, enabled state, scale, and click handler"
)]
fn queue_banner_pill_btn(
    id: &'static str,
    label: String,
    bg: Hsla,
    fg: Hsla,
    weight: FontWeight,
    enabled: bool,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .when(enabled, |el| el.cursor_pointer().hover(|s| s.opacity(0.88)))
        .when(!enabled, |el| el.opacity(0.42))
        .h(px(spx(ui_scale, 18.5)))
        .px(px(spx(ui_scale, 6.5)))
        .rounded(px(spx(ui_scale, 5.0)))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(ui_scale, 9.0)))
        .line_height(px(spx(ui_scale, 12.0)))
        .font_weight(weight)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            cx.stop_propagation();
            if enabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label)
        .into_any_element()
}
