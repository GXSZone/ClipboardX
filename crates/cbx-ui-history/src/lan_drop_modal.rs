//! On-demand, zero-standby-port LAN QR pairing and mobile quick-drop modal overlay
//! for [`HistoryPanel`].
//!
//! Never instantiates LAN drop server during startup or idle standby. A temporary TCP
//! listener and 128-bit random token are created strictly when the user opens the modal,
//! and are torn down synchronously upon closing, pressing `Escape`, rotating the token,
//! switching tabs, hiding the panel, or reaching the session TTL.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cbx_domain::{ClipItem, ClipKind, ClipboardPayload};
use cbx_domain::{LanDropConfig, LanSharedClip};
use cbx_ipc::host::LanDropSession;
use cbx_ui_primitives::{
    AppIcon, KitIcon, ThemePalette, app_icon, inter_font_family, is_blind_dragging, kit_icon,
    mono_font_family, reset_blind_drag_click_guard, settings_close_button, spx,
    was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, Image, ImageFormat, ImageSource,
    MouseButton, ObjectFit, Task, Window, div, img, px, rgb,
};

use cbx_ui_core::image_registry::png_dimensions;
use cbx_ui_core::platform_bridge::ui_weight_bold;

use super::shared_ui::{centered_modal_overlay, floating_modal_card};
use super::{HistoryPanel, RowEntry};

const LAN_DROP_TICK_INTERVAL_MS: u64 = 250;
const URL_COPY_FEEDBACK_TTL: Duration = Duration::from_millis(1500);

struct LanDropQrView {
    qr_image: Arc<Image>,
    qr_size_px: f32,
    ttl_label: String,
    ttl_bg: Hsla,
    ttl_fg: Hsla,
    has_shared_clip: bool,
}

struct LanDropUrlView {
    pairing_url: String,
    copy_btn_label: String,
    copy_bg: Hsla,
    copy_fg: Hsla,
}

/// Active state for an open LAN QR quick-drop modal session.
/// Dropping this struct deterministically stops the underlying LAN drop server listener
/// and cancels the periodic countdown task.
pub(crate) struct LanDropModalState {
    server: Box<dyn LanDropSession>,
    qr_image: Arc<Image>,
    config_template: LanDropConfig,
    received_count: Arc<AtomicUsize>,
    last_synced_received: usize,
    has_shared_clip: bool,
    url_copied_at: Option<Instant>,
    _countdown_task: Option<Task<()>>,
}

impl Drop for LanDropModalState {
    fn drop(&mut self) {
        self.server.stop();
    }
}

impl LanDropModalState {
    pub(super) fn has_pending_received(&self) -> bool {
        self.received_count.load(Ordering::Acquire) > self.last_synced_received
    }

    fn remaining_seconds(&self, now: Instant) -> u64 {
        let rem = self.server.expires_at().saturating_duration_since(now);
        let millis = rem.as_millis();
        if millis == 0 {
            0
        } else {
            u64::try_from(millis.div_ceil(1000)).unwrap_or(0)
        }
    }
}

fn parse_meta_dimensions(meta_json: &str) -> (u32, u32) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(meta_json) else {
        return (0, 0);
    };
    let w = val
        .get("width")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0) as u32;
    let h = val
        .get("height")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0) as u32;
    (w, h)
}

fn clip_item_text_to_lan_shared(item: &ClipItem) -> Option<LanSharedClip> {
    let text = item
        .summary
        .derived_text
        .as_deref()
        .unwrap_or(item.full_text.as_str());
    (!text.is_empty()).then(|| LanSharedClip::Text {
        plain: text.to_owned(),
    })
}

fn clip_item_to_lan_shared_off_thread(
    history: &dyn cbx_ipc::host::HistoryQueryPort,
    item: &ClipItem,
) -> Option<LanSharedClip> {
    match item.summary.kind {
        ClipKind::Image => {
            let blob_ref = item
                .primary_blob_ref()
                .or(item.summary.thumb_ref.as_deref())?;
            let png_bytes = history.load_blob_png(blob_ref.to_owned()).ok()?;
            if png_bytes.is_empty() {
                return None;
            }
            let (width, height) = png_dimensions(&png_bytes)
                .unwrap_or_else(|| parse_meta_dimensions(&item.summary.meta_json));
            Some(LanSharedClip::Image {
                png_bytes,
                width,
                height,
            })
        }
        ClipKind::Text | ClipKind::RichText | ClipKind::Files => clip_item_text_to_lan_shared(item),
    }
}

impl HistoryPanel {
    /// Returns `true` when the on-demand LAN QR quick-drop modal is currently open.
    pub(super) fn is_lan_drop_open(&self) -> bool {
        self.lan_drop.is_some()
    }

    /// Synchronously stops any active LAN drop server and clears modal state so the TCP port
    /// is guaranteed closed before returning.
    pub(super) fn stop_lan_drop_server(&mut self) -> bool {
        self.lan_drop_sync_gen = self.lan_drop_sync_gen.wrapping_add(1);
        self.lan_drop_sync_task = None;
        if let Some(mut state) = self.lan_drop.take() {
            state.server.stop();
            true
        } else {
            false
        }
    }

    /// Toggles the LAN QR quick-drop modal from the top toolbar button.
    pub(super) fn toggle_lan_drop_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.lan_drop.is_some() {
            self.close_lan_drop_modal(window, cx);
        } else {
            self.open_lan_drop_modal(cx);
        }
    }

    /// Starts an on-demand LAN drop server with default configuration and opens the QR modal.
    pub(super) fn open_lan_drop_modal(&mut self, cx: &mut Context<'_, Self>) {
        self.open_lan_drop_modal_with_config(LanDropConfig::default(), cx);
    }

    /// Starts an on-demand LAN drop server with `config`, synchronizes the currently selected
    /// desktop clip for mobile extraction, and launches the bounded-TTL countdown watcher.
    pub(super) fn open_lan_drop_modal_with_config(
        &mut self,
        config: LanDropConfig,
        cx: &mut Context<'_, Self>,
    ) {
        let _ = self.stop_lan_drop_server();
        self.close_group_popover();
        self.confirm_clear_open = false;
        self.color_picker = None;
        self.alias_editing_id = None;
        self.group_editing_id = None;

        let received_count = Arc::new(AtomicUsize::new(0));
        let received_for_cb = Arc::clone(&received_count);
        let server = match self.ports.sync().start_lan_drop(
            config.clone(),
            Arc::new(move || {
                received_for_cb.fetch_add(1, Ordering::AcqRel);
            }),
        ) {
            Ok(srv) => srv,
            Err(err) => {
                self.show_toast(
                    cbx_config::t!("lan_drop.start_err_toast", error = err.to_string())
                        .into_owned(),
                    cx,
                );
                return;
            }
        };

        let qr_image = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            server.qr_png_bytes().to_vec(),
        ));

        let countdown_task = cx.spawn(async move |weak, cx| {
            let mut last_sec = u64::MAX;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(LAN_DROP_TICK_INTERVAL_MS))
                    .await;
                let keep_alive = weak
                    .update(cx, |panel, cx| {
                        panel.tick_lan_drop_session(&mut last_sec, cx)
                    })
                    .unwrap_or(false);
                if !keep_alive {
                    break;
                }
            }
        });

        self.lan_drop = Some(LanDropModalState {
            server,
            qr_image,
            config_template: config,
            received_count,
            last_synced_received: 0,
            has_shared_clip: false,
            url_copied_at: None,
            _countdown_task: Some(countdown_task),
        });
        self.sync_lan_drop_shared_clip(cx);
        cx.notify();
    }

    /// Stops the current session listener immediately and opens a fresh ephemeral port and token.
    pub(super) fn rotate_lan_drop_modal(&mut self, cx: &mut Context<'_, Self>) {
        let mut next_cfg = self
            .lan_drop
            .as_ref()
            .map_or_else(LanDropConfig::default, |st| st.config_template.clone());
        next_cfg.port = 0;
        let _ = self.stop_lan_drop_server();
        self.open_lan_drop_modal_with_config(next_cfg, cx);
    }

    /// Closes the LAN QR quick-drop modal, immediately stopping and releasing the TCP port,
    /// and returns keyboard focus to the panel root handle.
    pub(super) fn close_lan_drop_modal(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.stop_lan_drop_server() {
            self.focus_for_trigger(
                cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
                window,
                cx,
            );
            cx.notify();
        }
    }

    fn tick_lan_drop_session(
        &mut self,
        last_displayed_sec: &mut u64,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let now = Instant::now();
        let Some(state) = self.lan_drop.as_ref() else {
            return false;
        };
        let remaining = state.remaining_seconds(now);
        if remaining == 0 || !state.server.is_running() {
            let _ = self.stop_lan_drop_server();
            cx.notify();
            return false;
        }

        let received_updated = self.sync_lan_drop_received(cx);
        if remaining != *last_displayed_sec || received_updated {
            *last_displayed_sec = remaining;
            cx.notify();
        }
        true
    }

    /// Pulls any newly ingested mobile items into the visible history list and displays pending toasts.
    pub(crate) fn sync_lan_drop_received(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some((observed, synced)) = self.lan_drop.as_ref().map(|st| {
            (
                st.received_count.load(Ordering::Acquire),
                st.last_synced_received,
            )
        }) else {
            return false;
        };
        if observed <= synced {
            return false;
        }
        if let Some(st) = self.lan_drop.as_mut() {
            st.last_synced_received = observed;
        }
        self.sync_pending_toast(cx);
        self.item_cache.clear();
        self.refresh_items_with_scroll(cx, true);
        self.sync_lan_drop_shared_clip(cx);
        true
    }

    /// Synchronizes the currently selected clip into the active LAN drop server shared slot
    /// without blocking the UI thread on SQLite or blob reads; hot text hits apply immediately
    /// while unhydrated items and images load off-thread with generation and authorization checks.
    pub(super) fn sync_lan_drop_shared_clip(&mut self, cx: &mut Context<'_, Self>) {
        if self.lan_drop.is_none() {
            self.lan_drop_sync_gen = self.lan_drop_sync_gen.wrapping_add(1);
            self.lan_drop_sync_task = None;
            return;
        }
        let target_summary = self
            .active_index
            .and_then(|ix| self.rows.get(ix))
            .and_then(|row| match row {
                RowEntry::Clip(s) => Some((**s).clone()),
                RowEntry::Vault(_) => None,
            })
            .or_else(|| self.selected_item.as_ref().map(|it| it.summary.clone()));
        let Some(expected_summary) = target_summary else {
            self.lan_drop_sync_gen = self.lan_drop_sync_gen.wrapping_add(1);
            self.lan_drop_sync_task = None;
            if let Some(st) = self.lan_drop.as_mut() {
                st.server.set_shared_clip(None);
                st.has_shared_clip = false;
            }
            return;
        };
        let target_id = expected_summary.id;
        let history = self.ports.query();
        let expected_epochs = history.live_epochs();
        if !history.authorize_clip_access(target_id, expected_epochs.0, expected_epochs.2) {
            self.lan_drop_sync_gen = self.lan_drop_sync_gen.wrapping_add(1);
            self.lan_drop_sync_task = None;
            if let Some(st) = self.lan_drop.as_mut() {
                st.server.set_shared_clip(None);
                st.has_shared_clip = false;
            }
            return;
        }

        // Hot fast path for already-hydrated non-image clips (zero SQLite or blob I/O).
        let hot_item = self
            .selected_item
            .as_ref()
            .filter(|it| {
                self.selected_item_hydrated
                    && it.summary.id == target_id
                    && it.summary.same_persisted_state(&expected_summary)
            })
            .cloned()
            .or_else(|| {
                self.item_cache
                    .get(&target_id)
                    .filter(|(it, _)| it.summary.same_persisted_state(&expected_summary))
                    .map(|(it, _)| it.clone())
            });
        if let Some(ref item) = hot_item
            && item.summary.kind != ClipKind::Image
        {
            self.lan_drop_sync_gen = self.lan_drop_sync_gen.wrapping_add(1);
            self.lan_drop_sync_task = None;
            let shared = clip_item_text_to_lan_shared(item);
            let has_shared = shared.is_some();
            if let Some(st) = self.lan_drop.as_mut() {
                st.server.set_shared_clip(shared);
                st.has_shared_clip = has_shared;
            }
            return;
        }

        self.lan_drop_sync_gen = self.lan_drop_sync_gen.wrapping_add(1);
        let sync_gen = self.lan_drop_sync_gen;
        self.lan_drop_sync_task = Some(cx.spawn(async move |weak, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let item = match hot_item {
                        Some(it) => it,
                        None => history.load_cold_clip(target_id).ok()?,
                    };
                    if !item.summary.same_persisted_state(&expected_summary) {
                        return None;
                    }
                    let shared = clip_item_to_lan_shared_off_thread(history.as_ref(), &item);
                    Some((item.summary, shared))
                })
                .await;

            let _ = weak.update(cx, |panel, cx| {
                if panel.lan_drop_sync_gen != sync_gen {
                    return;
                }
                panel.lan_drop_sync_task = None;
                let live_history = panel.ports.query();
                if !crate::async_preview::epochs_and_clip_still_authorized(
                    &live_history,
                    target_id,
                    expected_epochs,
                ) {
                    if let Some(st) = panel.lan_drop.as_mut() {
                        st.server.set_shared_clip(None);
                        st.has_shared_clip = false;
                    }
                    cx.notify();
                    return;
                }
                let Some(st) = panel.lan_drop.as_mut() else {
                    return;
                };
                match loaded {
                    Some((_, shared)) => {
                        let has_shared = shared.is_some();
                        st.server.set_shared_clip(shared);
                        st.has_shared_clip = has_shared;
                    }
                    None => {
                        st.server.set_shared_clip(None);
                        st.has_shared_clip = false;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn copy_lan_drop_pairing_url(&mut self, cx: &mut Context<'_, Self>) {
        let Some(url) = self
            .lan_drop
            .as_ref()
            .map(|st| st.server.pairing_url().to_owned())
        else {
            return;
        };
        if let Err(err) = self
            .ports
            .paste()
            .write_clipboard_with_copy_cue(&ClipboardPayload::Text { plain: url })
        {
            tracing::warn!(error = %err, "copy LAN drop URL to clipboard failed");
            self.show_toast(
                cbx_config::t!("preview.copy_failed_toast", error = err.to_string()).into_owned(),
                cx,
            );
            return;
        }
        if let Some(st) = self.lan_drop.as_mut() {
            st.url_copied_at = Some(Instant::now());
        }
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(URL_COPY_FEEDBACK_TTL).await;
            let _ = weak.update(cx, |panel, cx| {
                if let Some(st) = panel.lan_drop.as_mut()
                    && st
                        .url_copied_at
                        .is_some_and(|at| at.elapsed() >= URL_COPY_FEEDBACK_TTL)
                {
                    st.url_copied_at = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Renders the borderless Bento LAN QR pairing modal when a session is active.
    pub(super) fn render_lan_drop_modal(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let state = self.lan_drop.as_ref()?;
        let now = Instant::now();
        let remaining_secs = state.remaining_seconds(now);
        let received = state.received_count.load(Ordering::Acquire);
        let pairing_url = state.server.pairing_url().to_owned();
        let qr_image = Arc::clone(&state.qr_image);
        let url_copied = state
            .url_copied_at
            .is_some_and(|at| at.elapsed() < URL_COPY_FEEDBACK_TTL);

        let ttl_label = cbx_config::t!(
            "lan_drop.ttl_stats",
            seconds = remaining_secs,
            received = received
        )
        .into_owned();
        let (ttl_bg, ttl_fg) = if remaining_secs <= 30 {
            (palette.accent_amber_soft, palette.accent_amber_ink)
        } else {
            (palette.accent_blue_soft, palette.accent_blue)
        };

        let copy_btn_label = if url_copied {
            cbx_config::t!("preview.copied").into_owned()
        } else {
            cbx_config::t!("lan_drop.copy_url_btn").into_owned()
        };
        let (copy_bg, copy_fg) = if url_copied {
            (palette.accent_green_soft, palette.accent_green_ink)
        } else {
            (palette.accent_blue_soft, palette.accent_blue)
        };

        let qr_size_px = spx(ui_scale, if self.is_slim { 132.0 } else { 152.0 });
        let has_shared_clip = state.has_shared_clip;

        let card = floating_modal_card("lan-drop-modal", 356.0, 13.0, 15.0, 9.0, ui_scale, palette)
            .child(self.render_lan_drop_header(ui_scale, palette, cx))
            .child(self.render_lan_drop_qr_section(
                LanDropQrView {
                    qr_image,
                    qr_size_px,
                    ttl_label,
                    ttl_bg,
                    ttl_fg,
                    has_shared_clip,
                },
                ui_scale,
                palette,
            ))
            .child(self.render_lan_drop_url_section(
                LanDropUrlView {
                    pairing_url,
                    copy_btn_label,
                    copy_bg,
                    copy_fg,
                },
                ui_scale,
                palette,
                cx,
            ))
            .child(self.render_lan_drop_footer_actions(ui_scale, palette, cx));

        Some(centered_modal_overlay(
            "lan-drop-backdrop",
            10.0,
            card,
            ui_scale,
            cx.listener(|this, _, win, cx| {
                this.close_lan_drop_modal(win, cx);
            }),
        ))
    }

    /// Renders the LAN drop modal title, subtitle, and header close button.
    fn render_lan_drop_header(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(spx(ui_scale, 8.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(spx(ui_scale, 2.0)))
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 13.0)))
                            .line_height(px(spx(ui_scale, 17.5)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.text_primary)
                            .child(cbx_config::t!("lan_drop.title").into_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .text_color(palette.text_muted)
                            .child(cbx_config::t!("lan_drop.subtitle").into_owned()),
                    ),
            )
            .child(settings_close_button(
                "lan-drop-header-close-btn",
                ui_scale,
                false,
                palette,
                cx.listener(|this, _, win, cx| {
                    this.close_lan_drop_modal(win, cx);
                }),
            ))
            .into_any_element()
    }

    /// Renders the QR code well, TTL pill, and current-sharing status hint.
    fn render_lan_drop_qr_section(
        &self,
        view: LanDropQrView,
        ui_scale: f32,
        palette: &ThemePalette,
    ) -> AnyElement {
        let LanDropQrView {
            qr_image,
            qr_size_px,
            ttl_label,
            ttl_bg,
            ttl_fg,
            has_shared_clip,
        } = view;
        div()
            .w_full()
            .rounded(px(spx(ui_scale, 11.0)))
            .bg(palette.bg_surface)
            .py(px(spx(ui_scale, 10.0)))
            .px(px(spx(ui_scale, 12.0)))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(spx(ui_scale, 7.5)))
            .child(
                div()
                    .id("lan-drop-qr-card")
                    .debug_selector(|| "lan-drop-qr-card".to_owned())
                    .rounded(px(spx(ui_scale, 10.0)))
                    .bg(rgb(0xFFFFFF))
                    .p(px(spx(ui_scale, 7.0)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(ImageSource::Image(qr_image))
                            .size(px(qr_size_px))
                            .object_fit(ObjectFit::Contain)
                            .flex_shrink_0(),
                    ),
            )
            .child(
                div()
                    .id("lan-drop-ttl-pill")
                    .debug_selector(|| "lan-drop-ttl-pill".to_owned())
                    .rounded(px(spx(ui_scale, 999.0)))
                    .bg(ttl_bg)
                    .px(px(spx(ui_scale, 10.0)))
                    .py(px(spx(ui_scale, 3.0)))
                    .font_family(inter_font_family())
                    .text_size(px(spx(ui_scale, 10.0)))
                    .line_height(px(spx(ui_scale, 13.5)))
                    .font_weight(ui_weight_bold())
                    .text_color(ttl_fg)
                    .child(ttl_label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(spx(ui_scale, 4.5)))
                    .when(has_shared_clip, |el| {
                        el.child(
                            div()
                                .size(px(spx(ui_scale, 5.5)))
                                .rounded(px(999.0))
                                .bg(palette.accent_green)
                                .flex_shrink_0(),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 9.2)))
                            .line_height(px(spx(ui_scale, 12.5)))
                            .text_color(palette.text_secondary)
                            .child(cbx_config::t!("lan_drop.sharing_current_hint").into_owned()),
                    ),
            )
            .into_any_element()
    }

    /// Renders the pairing URL field and copy-URL action button.
    fn render_lan_drop_url_section(
        &self,
        view: LanDropUrlView,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let LanDropUrlView {
            pairing_url,
            copy_btn_label,
            copy_bg,
            copy_fg,
        } = view;
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, 4.0)))
            .child(
                div()
                    .text_size(px(spx(ui_scale, 9.0)))
                    .line_height(px(spx(ui_scale, 12.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_muted)
                    .child(cbx_config::t!("lan_drop.url_label").into_owned()),
            )
            .child(
                div()
                    .id("lan-drop-url-slot")
                    .debug_selector(|| "lan-drop-url-slot".to_owned())
                    .w_full()
                    .h(px(spx(ui_scale, 28.0)))
                    .rounded(px(spx(ui_scale, 8.0)))
                    .bg(palette.bg_recessed)
                    .pl(px(spx(ui_scale, 9.0)))
                    .pr(px(spx(ui_scale, 4.5)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(ui_scale, 6.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono_font_family())
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .text_color(palette.text_primary)
                            .child(pairing_url),
                    )
                    .child(lan_drop_action_btn(
                        "lan-drop-copy-url-btn",
                        copy_btn_label,
                        20.5,
                        8.0,
                        9.2,
                        copy_bg,
                        copy_fg,
                        ui_weight_bold(),
                        Some(app_icon(AppIcon::Copy, spx(ui_scale, 10.0), copy_fg)),
                        false,
                        ui_scale,
                        cx.listener(|this, _, _, cx| {
                            this.copy_lan_drop_pairing_url(cx);
                        }),
                    )),
            )
            .into_any_element()
    }

    /// Renders the rotate-session and close modal footer buttons.
    fn render_lan_drop_footer_actions(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(spx(ui_scale, 7.0)))
            .child(lan_drop_action_btn(
                "lan-drop-rotate-btn",
                cbx_config::t!("lan_drop.refresh_btn").into_owned(),
                27.0,
                10.0,
                10.0,
                palette.bg_surface,
                palette.text_secondary,
                FontWeight::MEDIUM,
                Some(kit_icon(
                    KitIcon::RefreshCw,
                    spx(ui_scale, 11.0),
                    palette.text_secondary,
                )),
                false,
                ui_scale,
                cx.listener(|this, _, _, cx| {
                    this.rotate_lan_drop_modal(cx);
                }),
            ))
            .child(lan_drop_action_btn(
                "lan-drop-close-btn",
                cbx_config::t!("lan_drop.close_btn").into_owned(),
                27.0,
                11.0,
                10.0,
                palette.accent_blue,
                palette.accent_on_primary,
                ui_weight_bold(),
                None,
                true,
                ui_scale,
                cx.listener(|this, _, win, cx| {
                    this.close_lan_drop_modal(win, cx);
                }),
            ))
            .into_any_element()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_is_lan_drop_running(&self) -> bool {
        self.lan_drop
            .as_ref()
            .is_some_and(|st| st.server.is_running())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_lan_drop_session_info(&self) -> Option<(String, u16, String, usize)> {
        let st = self.lan_drop.as_ref()?;
        Some((
            st.server.pairing_url().to_owned(),
            st.server.port(),
            st.server.token().to_owned(),
            st.server.qr_png_bytes().len(),
        ))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_open_lan_drop_with_config(
        &mut self,
        config: LanDropConfig,
        cx: &mut Context<'_, Self>,
    ) {
        self.open_lan_drop_modal_with_config(config, cx);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "modal action button binds selector id, label, geometry, colors, icon, layout mode, scale, and callback"
)]
fn lan_drop_action_btn(
    id: &'static str,
    label: String,
    height_px: f32,
    pad_x: f32,
    font_px: f32,
    bg: Hsla,
    fg: Hsla,
    weight: FontWeight,
    icon: Option<AnyElement>,
    fill_width: bool,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .when(fill_width, |el| el.flex_1().min_w_0())
        .when(!fill_width, |el| el.flex_shrink_0())
        .h(px(spx(ui_scale, height_px)))
        .px(px(spx(ui_scale, pad_x)))
        .rounded(px(spx(ui_scale, 7.5)))
        .bg(bg)
        .hover(|s| s.opacity(0.88))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(spx(ui_scale, 4.5)))
        .text_size(px(spx(ui_scale, font_px)))
        .line_height(px(spx(ui_scale, font_px + 3.5)))
        .font_weight(weight)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            cx.stop_propagation();
            if !is_blind_dragging() && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .when_some(icon, |el, ic| el.child(ic))
        .child(div().truncate().child(label))
        .into_any_element()
}
