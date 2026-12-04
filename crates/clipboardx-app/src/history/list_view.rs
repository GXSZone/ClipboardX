use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use clipboardx_model::{ClipItemId, ClipKind, ClipSummary, FilterTab, LayoutSpec, SmartSubtype};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Focusable, FontWeight, Image, ImageSource, MouseButton, ObjectFit,
    Pixels, Point, SharedString, StyledText, Window, div, img, list, px,
};
use rust_i18n::t;

use crate::history::drag_paste::should_activate_pressed_clip;
use crate::history::preview::{build_query_highlights, format_relative_time};
use crate::icons::{
    AppIcon, app_icon, input_shield, is_blind_dragging, kit_icon, reset_blind_drag_click_guard,
    was_blind_drag_consumed,
};
use crate::theme::{
    ThemePalette, extract_color_swatch_hsla, lerp_f32, mono_font_family, ui_weight_bold,
};
use crate::vault::{
    RowContextMenuCb, RowHoverCb, RowIndexCb, VaultRowActions, render_vault_list_row,
};

use super::{
    ContextMenuState, HistoryPanel, MAX_FETCH_LIMIT, PanelRequest, RowEntry, RowIconDragState,
    TAB_HOVER_DWELL_MS, next_hover_state, spx,
};

type ClipPressCb = Rc<dyn Fn(ClipItemId, usize, bool, &mut App)>;
type ClipActivateCb = Rc<dyn Fn(ClipItemId, bool, &mut App)>;
type RowIconDragStartCb = Rc<dyn Fn(usize, ClipItemId, bool, Point<Pixels>, &mut App)>;

pub(super) struct ClipRowActions {
    on_press: ClipPressCb,
    on_activate: ClipActivateCb,
    on_hover: RowHoverCb,
    on_context_menu: RowContextMenuCb,
    on_icon_drag_start: RowIconDragStartCb,
}

pub(super) struct ClipRowProps<'a> {
    ix: usize,
    summary: &'a ClipSummary,
    thumb: Option<Arc<Image>>,
    group_label: Option<&'a str>,
    search_query: &'a str,
    mask_sensitive: bool,
    is_active: bool,
    is_multi_selected: bool,
    is_pointer_hovered: bool,
    is_drag_source: bool,
    is_pin_drop_target: bool,
    slim_visual: bool,
    ui_scale: f32,
}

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
                                if this.runtime.vault.is_unlocked(
                                    this.runtime.snapshot_config().vault_unlock_policy,
                                    this.runtime.snapshot_config().vault_timeout_minutes,
                                ) {
                                    this.vault_ui.open_new(window, cx);
                                    cx.notify();
                                } else {
                                    let focus =
                                        this.vault_ui.passphrase_input.read(cx).focus_handle(cx);
                                    window.focus(&focus, cx);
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
                        let label = t!(tab.i18n_key()).to_string();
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
                    Some(name) => t!("groups.filter_active", name = name).to_string(),
                    None => t!("groups.filter_btn").to_string(),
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
        let update_is_ready = matches!(
            update_state,
            crate::state::UpdateStatus::ReadyToRestart { .. }
        );
        let update_is_downloading =
            matches!(update_state, crate::state::UpdateStatus::Downloading(_));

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
            t!("settings.about.banner_ready", version = info.version).to_string()
        } else if update_is_downloading {
            t!("settings.about.banner_downloading", version = info.version).to_string()
        } else {
            t!("settings.about.banner_available", version = info.version).to_string()
        };
        let summary_opt = if slim_visual || update_is_ready || update_is_downloading {
            None
        } else {
            info.headline_note()
        };
        let cta_label = if update_is_ready {
            t!("settings.about.banner_restart_btn").to_string()
        } else {
            t!("settings.about.banner_view_btn").to_string()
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

    pub(super) fn render_history_list(
        &self,
        ctx: &PanelChromeCtx<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rows_snapshot = Rc::clone(&self.rows);
        if ctx.slim_visual && rows_snapshot.is_empty() {
            return render_slim_empty_state(ctx.is_accounts, ctx.palette);
        }

        let active_index = self.active_index;
        let pointer_hovered_index = self.pointer_hovered_index;
        let runtime_for_list = Rc::clone(&self.runtime);
        let groups_for_list = self.groups.clone();
        let search_query_for_list = self.search_query.clone();
        let mask_sensitive_for_list = ctx.mask_sensitive;
        let active_row_drag = self.row_icon_drag;
        let multi_sel_snapshot = self.multi_selection.clone();
        let ui_scale = ctx.ui_scale;
        let slim_visual = ctx.slim_visual;
        let list_palette = ctx.palette.clone();
        let list_weak = cx.weak_entity();
        let total_count_for_list = self.total_count;
        let fetch_limit_for_list = self.fetch_limit;

        list(self.list_state.clone(), move |ix, _window, cx| {
            let Some(entry) = rows_snapshot.get(ix) else {
                return div().into_any_element();
            };
            if ix + 15 >= rows_snapshot.len()
                && rows_snapshot.len() >= fetch_limit_for_list
                && (rows_snapshot.len() as u64) < total_count_for_list
                && fetch_limit_for_list < MAX_FETCH_LIMIT
            {
                let weak_more = list_weak.clone();
                cx.defer(move |cx| {
                    let _ = weak_more.update(cx, |panel, cx| {
                        let _ = panel.maybe_load_more(cx);
                    });
                });
            }
            let is_active = active_index == Some(ix);
            let is_pointer_hovered = pointer_hovered_index == Some(ix);

            let weak_press = list_weak.clone();
            let on_clip_press: ClipPressCb =
                Rc::new(move |clip_id, row_ix, toggle_multi, cx: &mut App| {
                    let _ = weak_press.update(cx, |panel, cx| {
                        if toggle_multi {
                            panel.pressed_clip_id = None;
                            panel.multi_selection.toggle(clip_id, row_ix);
                            panel.select_index(row_ix, cx);
                            cx.notify();
                        } else {
                            panel.pressed_clip_id = Some(clip_id);
                        }
                    });
                });

            let weak_clip_act = list_weak.clone();
            let on_clip_activate: ClipActivateCb =
                Rc::new(move |clip_id, shift_held, cx: &mut App| {
                    let _ = weak_clip_act.update(cx, |panel, cx| {
                        let pressed = panel.pressed_clip_id.take();
                        if !should_activate_pressed_clip(pressed, clip_id) {
                            return;
                        }
                        panel.multi_selection.clear();
                        panel.activate_clip_by_id(clip_id, shift_held, cx);
                    });
                });

            let weak_act = list_weak.clone();
            let on_activate: RowIndexCb = Rc::new(move |idx, cx: &mut App| {
                let _ = weak_act.update(cx, |panel, cx| {
                    panel.select_index(idx, cx);
                    panel.activate_selected(false, cx);
                });
            });

            let weak_hov = list_weak.clone();
            let on_hover: RowHoverCb = Rc::new(move |idx, entered, cx: &mut App| {
                let _ = weak_hov.update(cx, |panel, cx| {
                    if panel.context_menu.is_some() {
                        return;
                    }
                    let (next_active, next_pointer) = next_hover_state(
                        panel.active_index,
                        panel.pointer_hovered_index,
                        idx,
                        entered,
                    );
                    let active_changed = panel.active_index != next_active;
                    let pointer_changed = panel.pointer_hovered_index != next_pointer;
                    if !active_changed && !pointer_changed {
                        return;
                    }
                    panel.active_index = next_active;
                    panel.pointer_hovered_index = next_pointer;

                    if !panel.is_slim && !panel.is_editing_inline() {
                        if active_changed {
                            panel.load_preview_entry();
                        }
                    } else if panel.is_slim {
                        let hover_req = next_pointer
                            .and_then(|ix| panel.hover_preview_request_for_index(ix, false));
                        (panel.on_request)(PanelRequest::HoverPreview(hover_req));
                    }
                    cx.notify();
                });
            });

            let weak_ctx = list_weak.clone();
            let on_context_menu: RowContextMenuCb = Rc::new(move |idx, pos, cx: &mut App| {
                let _ = weak_ctx.update(cx, |panel, cx| {
                    (panel.on_request)(PanelRequest::HoverPreview(None));
                    panel.select_index(idx, cx);
                    panel.pointer_hovered_index = None;
                    panel.context_menu = Some(ContextMenuState {
                        row_index: idx,
                        position: pos,
                    });
                    cx.notify();
                });
            });

            match entry {
                RowEntry::Clip(summary) => {
                    let thumb = if summary.kind == ClipKind::Image {
                        runtime_for_list
                            .cached_image_thumb(summary.id)
                            .map(|cached| cached.image)
                    } else {
                        None
                    };
                    let group_label = summary.group_id.and_then(|gid| {
                        groups_for_list
                            .iter()
                            .find(|g| g.id == gid)
                            .map(|g| g.name.as_str())
                    });
                    let weak_drag = list_weak.clone();
                    let on_icon_drag_start: RowIconDragStartCb =
                        Rc::new(move |row_ix, clip_id, is_top_pinned, pos, cx| {
                            let _ = weak_drag.update(cx, |panel, cx| {
                                if panel.native_drag_in_flight.load(Ordering::Acquire) {
                                    return;
                                }
                                panel.row_icon_drag = Some(RowIconDragState {
                                    item_id: clip_id,
                                    source_row_index: row_ix,
                                    is_top_pinned,
                                    start_pos: pos,
                                    active: false,
                                    target_pinned_index: None,
                                });
                                cx.notify();
                            });
                        });
                    let is_drag_source = active_row_drag.is_some_and(|d| d.item_id == summary.id);
                    let is_pin_drop_target = active_row_drag.is_some_and(|d| {
                        d.active
                            && d.is_top_pinned
                            && summary.is_top_pinned()
                            && d.item_id != summary.id
                            && d.target_pinned_index.is_some_and(|t| {
                                let cur_pin_idx = rows_snapshot
                                    .iter()
                                    .take(ix)
                                    .filter(|r| matches!(r, RowEntry::Clip(s) if s.is_top_pinned()))
                                    .count();
                                cur_pin_idx == t
                            })
                    });
                    let is_multi_selected = multi_sel_snapshot.contains(summary.id);
                    let actions = ClipRowActions {
                        on_press: on_clip_press,
                        on_activate: on_clip_activate,
                        on_hover,
                        on_context_menu,
                        on_icon_drag_start,
                    };
                    render_clip_row(
                        ClipRowProps {
                            ix,
                            summary,
                            thumb,
                            group_label,
                            search_query: &search_query_for_list,
                            mask_sensitive: mask_sensitive_for_list,
                            is_active,
                            is_multi_selected,
                            is_pointer_hovered,
                            is_drag_source,
                            is_pin_drop_target,
                            slim_visual,
                            ui_scale,
                        },
                        &list_palette,
                        actions,
                    )
                }
                RowEntry::Vault(v_entry) => {
                    let weak_del = list_weak.clone();
                    render_vault_list_row(
                        ix,
                        v_entry,
                        is_active,
                        is_pointer_hovered,
                        ui_scale,
                        &list_palette,
                        VaultRowActions {
                            on_activate,
                            on_hover,
                            on_context_menu,
                            on_quick_delete: Rc::new(move |id, cx| {
                                let _ = weak_del.update(cx, |panel, cx| {
                                    let _ = panel.runtime.vault.delete_entry(id);
                                    panel.refresh_items(cx);
                                });
                            }),
                        },
                    )
                }
            }
        })
        .size_full()
        .into_any_element()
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
            t!("groups.filter_active_hint").to_string()
        } else if is_accounts {
            t!("footer.vault_hint").to_string()
        } else if slim_visual {
            t!("footer.slim_hint").to_string()
        } else {
            t!("footer.dual_hint").to_string()
        };

        let status_dot_color = if is_paused || (is_accounts && !vault_unlocked) {
            palette.accent_amber
        } else {
            palette.accent_green
        };
        let status_label = if is_paused {
            t!("footer.paused").to_string()
        } else if is_accounts {
            t!("footer.vault_encrypted").to_string()
        } else if slim_visual {
            t!("footer.docked_right").to_string()
        } else {
            t!("footer.encrypted_local").to_string()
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
            t!("multi_select.merge_newline_short").to_string()
        } else {
            t!("multi_select.merge_newline").to_string()
        };
        let merge_sp_label = if slim_visual {
            t!("multi_select.merge_space_short").to_string()
        } else {
            t!("multi_select.merge_space").to_string()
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
                    .child(t!("multi_select.selected_count", count = count).to_string()),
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
                            .child(t!("multi_select.batch_delete").to_string()),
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
                            .child(t!("multi_select.cancel").to_string()),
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
                            .child(t!("toast.undo_btn").to_string()),
                    )
                })
                .into_any_element(),
        )
    }
}

pub(super) fn display_preview_for_summary(summary: &ClipSummary, mask_sensitive: bool) -> String {
    let alias_trimmed = summary.alias.trim();
    if !alias_trimmed.is_empty() {
        return alias_trimmed.to_owned();
    }
    if mask_sensitive && !summary.meta_json.is_empty() {
        let meta: serde_json::Value = serde_json::from_str(&summary.meta_json).unwrap_or_default();
        if meta["is_sensitive"].as_bool() == Some(true)
            && let Some(masked) = meta["masked_preview"].as_str()
            && !masked.is_empty()
        {
            return masked.to_owned();
        }
    }
    summary.preview_text.clone()
}

/// Renders a single clipboard history row inside the virtualized list.
fn render_clip_row(
    props: ClipRowProps<'_>,
    palette: &ThemePalette,
    actions: ClipRowActions,
) -> AnyElement {
    let ClipRowProps {
        ix,
        summary,
        thumb,
        group_label,
        search_query,
        mask_sensitive,
        is_active,
        is_multi_selected,
        is_pointer_hovered,
        is_drag_source,
        is_pin_drop_target,
        slim_visual,
        ui_scale,
    } = props;
    let row_stride =
        (LayoutSpec::LIST_ROW_HEIGHT * ui_scale).round() + (4.0 * ui_scale).round().max(3.0);
    let row_bg = if is_multi_selected {
        palette.accent_blue_soft
    } else if is_active {
        palette.bg_selected
    } else if is_pointer_hovered {
        palette.bg_hover
    } else {
        gpui_kit::transparent_black()
    };

    let alias_trimmed = summary.alias.trim();
    let has_alias = !alias_trimmed.is_empty();
    let is_color = summary.subtype == SmartSubtype::Color;
    let is_mono_title = !has_alias
        && (is_color
            || matches!(
                summary.subtype,
                SmartSubtype::Code | SmartSubtype::Json | SmartSubtype::Jwt
            ));
    let source = summary.source_app_name.as_deref().unwrap_or("System");
    let rel_time = format_relative_time(summary.updated_at_ms);

    let subtitle = if let Some(snippet) = summary.match_snippet.as_deref() {
        format!("{source} · {snippet}")
    } else if let Some(gname) = group_label {
        format!("{source} · {gname}")
    } else if !summary.ocr_text.trim().is_empty() {
        format!("{source} · {}", t!("preview.ocr_done_tag"))
    } else {
        source.to_owned()
    };
    let display_title = display_preview_for_summary(summary, mask_sensitive);
    let title_highlights = build_query_highlights(&display_title, search_query, palette);
    let subtitle_highlights = if summary.match_snippet.is_some() {
        build_query_highlights(&subtitle, search_query, palette)
    } else {
        Vec::new()
    };

    let show_paste_action = is_active && slim_visual && !is_multi_selected;
    let right_tag = if show_paste_action {
        t!("footer.paste").to_string()
    } else {
        rel_time
    };

    let left_icon_inner: AnyElement = if is_multi_selected {
        div()
            .size(px(22.0))
            .rounded(px(6.0))
            .bg(palette.accent_blue)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.0))
            .font_weight(FontWeight::BOLD)
            .text_color(palette.accent_on_primary)
            .child("✓")
            .into_any_element()
    } else if is_color {
        let swatch = extract_color_swatch_hsla(&summary.preview_text, &summary.meta_json)
            .unwrap_or(palette.accent_blue);
        div()
            .size(px(22.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(16.0)).rounded(px(5.0)).bg(swatch))
            .into_any_element()
    } else if summary.kind == ClipKind::Image {
        div()
            .size(px(22.0))
            .rounded(px(5.0))
            .bg(palette.bg_elevated)
            .overflow_hidden()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(if let Some(decoded) = thumb {
                img(ImageSource::Image(decoded))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else {
                kit_icon(IconName::Image, 12.0, palette.text_muted)
            })
            .into_any_element()
    } else {
        let ic = match summary.kind {
            ClipKind::Files => AppIcon::File,
            _ => match summary.subtype {
                SmartSubtype::Code | SmartSubtype::Json | SmartSubtype::Jwt => AppIcon::Code,
                SmartSubtype::Url => AppIcon::Link,
                _ => AppIcon::Text,
            },
        };
        let fg = if is_active {
            palette.text_primary
        } else {
            palette.text_muted
        };
        div()
            .size(px(22.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(app_icon(ic, 14.0, fg))
            .into_any_element()
    };

    let id = summary.id;
    let is_pinned = summary.is_pinned;
    let is_top_pinned = summary.is_top_pinned();
    let on_icon_drag = Rc::clone(&actions.on_icon_drag_start);
    let left_visual: AnyElement =
        if !is_multi_selected && is_top_pinned && (is_pointer_hovered || is_drag_source) {
            let dot_color = palette.accent_blue;
            let grip_bg = if is_drag_source {
                palette.accent_blue_soft
            } else {
                palette.bg_elevated
            };
            let dot = move || div().size(px(2.4)).rounded(px(999.0)).bg(dot_color);
            div()
                .size(px(22.0))
                .rounded(px(6.0))
                .bg(grip_bg)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(2.2))
                .child(div().flex().gap(px(2.6)).child(dot()).child(dot()))
                .child(div().flex().gap(px(2.6)).child(dot()).child(dot()))
                .child(div().flex().gap(px(2.6)).child(dot()).child(dot()))
                .into_any_element()
        } else {
            left_icon_inner
        };
    let left_slot = div()
        .id(SharedString::from(format!("clip-row-drag-{}", id.0)))
        .size(px(22.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(palette.bg_hover))
        .flex_shrink_0()
        .cursor_grab()
        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
            if ev.modifiers.secondary(cx) {
                return;
            }
            cx.stop_propagation();
            on_icon_drag(ix, id, is_top_pinned, ev.position, cx);
        })
        .child(left_visual);

    let title_div = div()
        .flex_1()
        .min_w_0()
        .when(is_mono_title, |el| {
            el.font_family(crate::theme::mono_font_family())
        })
        .text_size(px(spx(ui_scale, 12.0)))
        .line_height(px(spx(ui_scale, 15.5)))
        .font_weight(if is_active || is_multi_selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(palette.text_primary)
        .truncate()
        .child(if title_highlights.is_empty() {
            StyledText::new(display_title).into_any_element()
        } else {
            StyledText::new(display_title)
                .with_highlights(title_highlights)
                .into_any_element()
        });

    let subtitle_div = div()
        .text_size(px(spx(ui_scale, 10.0)))
        .line_height(px(spx(ui_scale, 13.0)))
        .text_color(palette.text_muted)
        .truncate()
        .child(if subtitle_highlights.is_empty() {
            StyledText::new(subtitle).into_any_element()
        } else {
            StyledText::new(subtitle)
                .with_highlights(subtitle_highlights)
                .into_any_element()
        });

    let on_press = Rc::clone(&actions.on_press);
    let on_activate = Rc::clone(&actions.on_activate);
    let on_hover = Rc::clone(&actions.on_hover);
    let on_ctx = Rc::clone(&actions.on_context_menu);

    div()
        .id(SharedString::from(format!("clip-row-{}", id.0)))
        .w_full()
        .h(px(row_stride))
        .pb(px(2.0))
        .on_hover(move |hovered, _, cx| {
            if !is_blind_dragging() {
                on_hover(ix, *hovered, cx);
            }
        })
        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
            reset_blind_drag_click_guard();
            on_press(id, ix, ev.modifiers.secondary(cx), cx);
        })
        .on_mouse_up(MouseButton::Left, move |ev, _, cx| {
            if !ev.modifiers.secondary(cx) && !is_blind_dragging() && !was_blind_drag_consumed() {
                on_activate(id, ev.modifiers.shift, cx);
            }
        })
        .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
            cx.stop_propagation();
            on_ctx(ix, ev.position, cx);
        })
        .child(
            div()
                .relative()
                .size_full()
                .rounded(px(9.0))
                .bg(row_bg)
                .when(is_drag_source, |el| el.opacity(0.55))
                .px(px(10.0))
                .py(px(6.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(10.0))
                .when(is_pin_drop_target, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(0.0))
                            .left(px(8.0))
                            .right(px(8.0))
                            .h(px(2.0))
                            .rounded(px(99.0))
                            .bg(palette.accent_blue),
                    )
                })
                .child(left_slot)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .min_w_0()
                                .when(is_top_pinned, |el| {
                                    el.child(kit_icon(IconName::Pin, 9.5, palette.accent_blue))
                                })
                                .when(is_pinned, |el| {
                                    el.child(kit_icon(
                                        IconName::StarFill,
                                        9.5,
                                        palette.accent_amber,
                                    ))
                                })
                                .child(title_div),
                        )
                        .child(subtitle_div),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(if show_paste_action {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if show_paste_action {
                                    palette.accent_blue
                                } else {
                                    palette.text_muted
                                })
                                .child(right_tag),
                        )
                        .when(!show_paste_action && !is_multi_selected && ix < 9, |el| {
                            el.child(
                                div()
                                    .px(px(3.5))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(palette.bg_elevated)
                                    .font_family(mono_font_family())
                                    .text_size(px(8.5))
                                    .line_height(px(11.0))
                                    .text_color(palette.text_muted)
                                    .child(format!("^{}", ix + 1)),
                            )
                        }),
                ),
        )
        .into_any_element()
}

fn pin_window_topbar_btn(
    id: &'static str,
    pinned: bool,
    palette: &ThemePalette,
    drawer_open: f32,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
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
        .child(kit_icon(IconName::Pin, ic_sz, fg))
        .into_any_element()
}

fn settings_topbar_icon_btn(
    id: &'static str,
    show_update_dot: bool,
    palette: &ThemePalette,
    drawer_open: f32,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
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
    fg: gpui_kit::Hsla,
    bg_opt: Option<gpui_kit::Hsla>,
    palette: &ThemePalette,
    drawer_open: f32,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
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

fn render_slim_empty_state(is_accounts: bool, palette: &ThemePalette) -> AnyElement {
    let (badge, badge_bg, badge_fg, title, hint) = if is_accounts {
        (
            "KEY",
            palette.accent_amber_soft,
            palette.accent_amber,
            t!("vault.empty_title").to_string(),
            t!("vault.empty_hint").to_string(),
        )
    } else {
        (
            "CX",
            palette.bg_elevated,
            palette.accent_blue,
            t!("search.empty_title").to_string(),
            t!("search.empty_hint").to_string(),
        )
    };

    div()
        .size_full()
        .rounded(px(10.0))
        .bg(palette.bg_surface)
        .px(px(20.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(
            div()
                .size(px(34.0))
                .rounded(px(10.0))
                .bg(badge_bg)
                .flex()
                .items_center()
                .justify_center()
                .font_family(mono_font_family())
                .text_size(px(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(badge_fg)
                .child(badge),
        )
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(ui_weight_bold())
                .text_color(palette.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_size(px(10.5))
                .line_height(px(15.0))
                .text_color(palette.text_muted)
                .text_center()
                .child(hint),
        )
        .into_any_element()
}
