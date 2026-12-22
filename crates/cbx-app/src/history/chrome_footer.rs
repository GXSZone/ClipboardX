//! Footer status/keycap bar and transient undoable Toast overlay rendering for [`HistoryPanel`].
//!
//! Moved verbatim from `history/chrome.rs`; behavior is unchanged.

use std::time::Duration;

use cbx_model::{DsType, VaultUnlockPolicy};
use cbx_ui_primitives::{
    AppIcon, KeycapTone, ThemePalette, app_icon, keycap_pill, reset_blind_drag_click_guard, spx,
    was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, MouseButton, div, px};

use crate::platform_bridge::primary_modifier_is_command;

use super::PanelChromeCtx;
use crate::history::HistoryPanel;

impl HistoryPanel {
    pub(in crate::history) fn render_footer_bar(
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

        let left_status_text = if !slim_visual && !is_accounts && self.is_dual_batch_mode() {
            let sel_n = self.multi_selection.len();
            format!(
                "{} · {}",
                cbx_runtime::t!("multi_select.selected_count", count = sel_n),
                cbx_runtime::t!("multi_select.footer_hint")
            )
        } else if is_paused {
            format!("{count_text} · {}", cbx_runtime::t!("footer.paused"))
        } else if let Some(gid) = self.active_group
            && let Some(group) = self.groups.iter().find(|g| g.id == gid)
        {
            format!(
                "{} · {count_text} · {}",
                group.name,
                cbx_runtime::t!("groups.filter_active_hint")
            )
        } else if is_accounts {
            if vault_unlocked {
                match ctx.vault_policy {
                    VaultUnlockPolicy::PromptWithTimeout => {
                        let mins = ctx.vault_timeout_minutes.max(1);
                        cbx_runtime::t!("footer.vault_unlocked_timeout", mins = mins).to_string()
                    }
                    VaultUnlockPolicy::OncePerSession
                    | VaultUnlockPolicy::TrustedDeviceNoPrompt => {
                        cbx_runtime::t!("footer.vault_unlocked_session").to_string()
                    }
                }
            } else {
                cbx_runtime::t!("footer.vault_hint").to_string()
            }
        } else if ctx.is_compact_single_line {
            let raw = cbx_runtime::t!("footer.slim_compact_hint").to_string();
            let hint = if use_cmd {
                raw
            } else {
                raw.replace('⌘', "^")
            };
            format!("{count_text} · {hint}")
        } else if slim_visual {
            cbx_runtime::t!("footer.slim_hint").to_string()
        } else {
            cbx_runtime::t!("footer.dual_hint").to_string()
        };

        let has_active_group_filter = !is_paused && self.active_group.is_some();

        div()
            .id("history-footer-drag")
            .w_full()
            .h(px(spx(ui_scale, 18.0)))
            .pl(px(spx(ui_scale, 10.0)))
            .pr(px(spx(ui_scale, 8.0)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(ui_scale, 6.0)))
            .child(
                div()
                    .id("footer-status-pill")
                    .when(is_paused || has_active_group_filter, |el| {
                        el.cursor_pointer()
                    })
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 5.0)))
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if was_blind_drag_consumed() {
                            return;
                        }
                        if is_paused {
                            let _ = this.runtime.toggle_pause();
                            cx.notify();
                        } else if has_active_group_filter {
                            this.toggle_group_popover(window, cx);
                        }
                    }))
                    .when(is_paused, |el| {
                        el.child(
                            div()
                                .size(px(spx(ui_scale, 6.0)))
                                .rounded_full()
                                .bg(palette.accent_amber)
                                .flex_shrink_0(),
                        )
                    })
                    .when(!is_paused && is_accounts && vault_unlocked, |el| {
                        el.child(app_icon(
                            AppIcon::Lock,
                            spx(ui_scale, 10.0),
                            palette.accent_green_ink,
                        ))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(spx(ui_scale, DsType::CAPTION_PX)))
                            .line_height(px(spx(ui_scale, DsType::CAPTION_LH)))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(palette.text_placeholder)
                            .child(left_status_text),
                    ),
            )
            .child(
                div()
                    .id("slim-footer-esc-pill")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.request_hide_window(cx);
                        }
                    }))
                    .child(keycap_pill(
                        "Esc",
                        KeycapTone::Default,
                        DsType::MICRO_PX,
                        ui_scale,
                        palette,
                    )),
            )
            .into_any_element()
    }

    pub(in crate::history) fn render_toast_banner(
        &self,
        slim_visual: bool,
        ui_scale: f32,
        body_px: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let banner = self.toast_banner.as_ref()?;
        let ttl = if banner.undoable {
            Duration::from_millis(4000)
        } else {
            Duration::from_millis(2800)
        };
        if banner.shown_at.elapsed() >= ttl {
            return None;
        }
        let undoable = banner.undoable;
        let toast_text = banner.message.clone();
        // High-contrast floating capsule centered above the left list column so it never
        // stretches clumsily across the full width or overlaps the bottom footer hint bar.
        let pill_bg = if palette.is_dark {
            gpui_kit::hsla(0.61, 0.22, 0.23, 0.96)
        } else {
            gpui_kit::hsla(0.61, 0.32, 0.16, 0.95)
        };
        let pill_fg = gpui_kit::hsla(0.0, 0.0, 1.0, 0.96);
        let muted_close_fg = gpui_kit::hsla(0.0, 0.0, 1.0, 0.62);
        let pill = div()
            .id("history-toast-banner")
            .occlude()
            .cursor_pointer()
            .max_w(px(spx(ui_scale, 296.0)))
            .rounded(px(999.0))
            .bg(pill_bg)
            .shadow(palette.popover_shadows())
            .pl(px(spx(ui_scale, 11.0)))
            .pr(px(spx(ui_scale, if undoable { 5.5 } else { 9.0 })))
            .py(px(spx(ui_scale, 4.5)))
            .flex()
            .items_center()
            .gap(px(spx(ui_scale, 7.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.toast_banner = None;
                cx.notify();
            }))
            .child(
                div()
                    .size(px(spx(ui_scale, 5.5)))
                    .flex_shrink_0()
                    .rounded(px(999.0))
                    .bg(if undoable {
                        palette.accent_blue
                    } else {
                        palette.accent_green
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(px(spx(ui_scale, 10.2)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pill_fg)
                    .truncate()
                    .child(toast_text),
            )
            .when(undoable, |el| {
                el.child(
                    div()
                        .id("history-toast-undo-btn")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(spx(ui_scale, 8.5)))
                        .py(px(spx(ui_scale, 2.5)))
                        .rounded(px(999.0))
                        .bg(palette.accent_blue)
                        .hover(|s| s.opacity(0.9))
                        .text_size(px(spx(ui_scale, 9.8)))
                        .line_height(px(spx(ui_scale, 13.0)))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.accent_on_primary)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.undo_last_delete(cx);
                        }))
                        .child(cbx_runtime::t!("toast.undo_btn").to_string()),
                )
            })
            .child(
                div()
                    .id("history-toast-close-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .size(px(spx(ui_scale, 16.0)))
                    .rounded(px(999.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(app_icon(AppIcon::Close, spx(ui_scale, 9.0), muted_close_fg)),
            );

        let anchor_col = div()
            .absolute()
            .bottom(px(spx(ui_scale, 34.0)))
            .left(px(body_px))
            .when(slim_visual, |d| d.right(px(body_px)))
            .when(!slim_visual, |d| {
                d.w(px(spx(ui_scale, cbx_model::LayoutSpec::LEFT_LIST_WIDTH)))
            })
            .flex()
            .items_center()
            .justify_center()
            .child(pill);

        Some(anchor_col.into_any_element())
    }
}
