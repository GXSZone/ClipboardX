//! Client-side E2EE WebDAV synchronization Bento preference card inside Storage & Backup settings.
//!
//! Persists non-secret endpoint/username/directory settings in `AppConfig` while isolating the
//! WebDAV application password and Argon2id E2EE master passphrase strictly inside
//! [`crate::runtime::SyncCredentialsStore`]. All network probes and incremental push/pull runs
//! execute asynchronously on `cx.background_executor()` off the GPUI UI thread.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{AppConfig, LayoutSpec, SettingsTab, WebDavSyncCadence};
use cbx_sync::{WebDavSyncStatusRecord, WebDavSyncTrigger};
use cbx_ui_primitives::{
    ThemePalette, reset_blind_drag_click_guard, scaled_toggle_track, was_blind_drag_consumed,
};
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, FontWeight, Hsla, MouseButton, Window, div, px,
};
use zeroize::Zeroizing;

use crate::runtime::{AppRuntime, UiEvent};

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SegmentedTrackSpec, SettingsTitleStyle, SettingsTypography, bento_subcard,
    recessed_input_slot, sec_head, segmented_track_bar, set_input_placeholder, spx, status_banner,
    title_subtitle_stack, tone_badge, two_col_row,
};

const DEFAULT_WEBDAV_REMOTE_DIR: &str = "ClipboardX-Sync";
const MIN_E2EE_PASSPHRASE_CHARS: usize = 6;
const MIN_E2EE_PASSPHRASE_BYTES: usize = 6;

/// Distinguishes the active in-flight WebDAV card operation so the user receives immediate,
/// accurate progress feedback without blocking tab switching or window dismissal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SyncBusyAction {
    SavingCredentials,
    TestingConnection,
    SyncingBidirectional,
}

impl SyncBusyAction {
    const fn status_locale_key(self) -> &'static str {
        match self {
            Self::SavingCredentials => "sync.saving_creds_status",
            Self::TestingConnection => "sync.testing_status",
            Self::SyncingBidirectional => "sync.syncing_status",
        }
    }
}

pub(super) struct SyncInputEntities {
    pub(super) endpoint: Entity<InputState>,
    pub(super) username: Entity<InputState>,
    pub(super) remote_dir: Entity<InputState>,
    pub(super) webdav_pass: Entity<InputState>,
    pub(super) e2ee_pass: Entity<InputState>,
}

struct SyncFormValues {
    endpoint_url: String,
    username: String,
    remote_dir: String,
    webdav_password: Zeroizing<String>,
    e2ee_passphrase: Zeroizing<String>,
}

fn new_prefilled_input(
    placeholder: String,
    initial: Option<&str>,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<'_, SettingsView>,
) -> Entity<InputState> {
    let init_owned = initial.filter(|s| !s.is_empty()).map(str::to_owned);
    cx.new(|cx| {
        let mut st = InputState::new(window, cx)
            .masked(masked)
            .placeholder(placeholder);
        if let Some(val) = init_owned {
            st.set_value(val, window, cx);
        }
        st
    })
}

pub(super) fn build_sync_input_entities(
    runtime: &AppRuntime,
    cfg: &AppConfig,
    window: &mut Window,
    cx: &mut Context<'_, SettingsView>,
) -> SyncInputEntities {
    let loaded_creds = runtime.load_sync_credentials().ok().flatten();
    let init_webdav_pw = loaded_creds
        .as_ref()
        .map(|(pw, _)| Zeroizing::new(pw.as_str().to_owned()));
    let init_e2ee_pw = loaded_creds.as_ref().and_then(|(_, e2ee_bytes)| {
        std::str::from_utf8(e2ee_bytes)
            .ok()
            .map(|s| Zeroizing::new(s.to_owned()))
    });

    SyncInputEntities {
        endpoint: new_prefilled_input(
            crate::t!("sync.endpoint_placeholder").into_owned(),
            Some(&cfg.webdav_endpoint_url),
            false,
            window,
            cx,
        ),
        username: new_prefilled_input(
            crate::t!("sync.username_placeholder").into_owned(),
            Some(&cfg.webdav_username),
            false,
            window,
            cx,
        ),
        remote_dir: new_prefilled_input(
            crate::t!("sync.remote_dir_placeholder").into_owned(),
            Some(&cfg.webdav_remote_dir),
            false,
            window,
            cx,
        ),
        webdav_pass: new_prefilled_input(
            crate::t!("sync.password_placeholder").into_owned(),
            init_webdav_pw.as_deref().map(String::as_str),
            true,
            window,
            cx,
        ),
        e2ee_pass: new_prefilled_input(
            crate::t!("sync.e2ee_pass_placeholder").into_owned(),
            init_e2ee_pw.as_deref().map(String::as_str),
            true,
            window,
            cx,
        ),
    }
}

fn is_valid_e2ee_passphrase(passphrase: &str) -> bool {
    passphrase.len() >= MIN_E2EE_PASSPHRASE_BYTES
        && passphrase.chars().count() >= MIN_E2EE_PASSPHRASE_CHARS
}

impl SettingsView {
    pub(super) fn refresh_sync_locale_placeholders(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        for (input, key) in [
            (&self.sync_endpoint_input, "sync.endpoint_placeholder"),
            (&self.sync_username_input, "sync.username_placeholder"),
            (&self.sync_remote_dir_input, "sync.remote_dir_placeholder"),
            (&self.sync_webdav_pass_input, "sync.password_placeholder"),
            (&self.sync_e2ee_pass_input, "sync.e2ee_pass_placeholder"),
        ] {
            set_input_placeholder(input, crate::i18n::translate(key).into_owned(), window, cx);
        }
    }

    pub(super) fn has_sync_ime_composition(&self, cx: &App) -> bool {
        [
            &self.sync_endpoint_input,
            &self.sync_username_input,
            &self.sync_remote_dir_input,
            &self.sync_webdav_pass_input,
            &self.sync_e2ee_pass_input,
        ]
        .into_iter()
        .any(|input| input.read(cx).is_composing())
    }

    fn read_sync_form_values(&self, cx: &App) -> SyncFormValues {
        let endpoint_url = self.sync_endpoint_input.read(cx).value().trim().to_owned();
        let username = self.sync_username_input.read(cx).value().trim().to_owned();
        let raw_dir = self
            .sync_remote_dir_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let remote_dir = if raw_dir.is_empty() {
            DEFAULT_WEBDAV_REMOTE_DIR.to_owned()
        } else {
            raw_dir
        };
        let webdav_password =
            Zeroizing::new(self.sync_webdav_pass_input.read(cx).value().to_string());
        let e2ee_passphrase =
            Zeroizing::new(self.sync_e2ee_pass_input.read(cx).value().to_string());

        SyncFormValues {
            endpoint_url,
            username,
            remote_dir,
            webdav_password,
            e2ee_passphrase,
        }
    }

    fn begin_sync_action(
        &mut self,
        action: SyncBusyAction,
        vals: &SyncFormValues,
        cx: &mut Context<'_, Self>,
    ) {
        self.runtime.update_config(|cfg| {
            cfg.webdav_endpoint_url = vals.endpoint_url.clone();
            cfg.webdav_username = vals.username.clone();
            cfg.webdav_remote_dir = vals.remote_dir.clone();
        });
        self.runtime.notify_sync_config_changed();
        self.sync_in_progress = true;
        self.sync_busy_action = Some(action);
        self.sync_activity_guard = Some(self.runtime.enter_sync_operation());
        self.sync_status = None;
        cx.notify();
    }

    fn finish_sync_action(
        &mut self,
        msg: String,
        is_err: bool,
        show_toast: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.sync_in_progress = false;
        self.sync_busy_action = None;
        self.sync_activity_guard = None;
        self.sync_status = Some((msg.clone(), is_err));
        if show_toast {
            self.show_feedback_toast(msg, is_err, cx);
        }
        cx.notify();
    }

    pub(super) fn save_sync_credentials_action(&mut self, cx: &mut Context<'_, Self>) {
        if self.sync_in_progress || self.has_sync_ime_composition(cx) {
            return;
        }
        let vals = self.read_sync_form_values(cx);
        if !vals.e2ee_passphrase.is_empty() && !is_valid_e2ee_passphrase(&vals.e2ee_passphrase) {
            self.sync_status = Some((crate::t!("sync.missing_e2ee_pass_err").into_owned(), true));
            cx.notify();
            return;
        }

        self.begin_sync_action(SyncBusyAction::SavingCredentials, &vals, cx);
        let creds_store = self.runtime.sync_credentials_store();
        let webdav_pw = vals.webdav_password;
        let e2ee_pw = Zeroizing::new(vals.e2ee_passphrase.as_bytes().to_vec());

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if webdav_pw.is_empty() && e2ee_pw.is_empty() {
                        creds_store.clear()
                    } else {
                        creds_store.save(&webdav_pw, &e2ee_pw)
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.runtime.invalidate_webdav_sync_caches();
                    view.finish_sync_action(
                        crate::t!("sync.creds_saved_ok").into_owned(),
                        false,
                        true,
                        cx,
                    );
                }
                Err(err) => view.finish_sync_action(err.to_string(), true, true, cx),
            });
        })
        .detach();
    }

    pub(super) fn test_webdav_connection_action(&mut self, cx: &mut Context<'_, Self>) {
        if self.sync_in_progress || self.has_sync_ime_composition(cx) {
            return;
        }
        let vals = self.read_sync_form_values(cx);
        if vals.endpoint_url.is_empty() {
            self.sync_status = Some((crate::t!("sync.missing_endpoint_err").into_owned(), true));
            cx.notify();
            return;
        }

        self.begin_sync_action(SyncBusyAction::TestingConnection, &vals, cx);
        let engine = self.runtime.engine.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    engine.test_webdav_connection(
                        vals.endpoint_url,
                        vals.username,
                        vals.webdav_password,
                        vals.remote_dir,
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.finish_sync_action(crate::t!("sync.test_ok").into_owned(), false, true, cx)
                }
                Err(err) => view.finish_sync_action(err.to_string(), true, true, cx),
            });
        })
        .detach();
    }

    pub(super) fn run_webdav_sync_now_action(&mut self, cx: &mut Context<'_, Self>) {
        if self.sync_in_progress || self.has_sync_ime_composition(cx) {
            return;
        }
        let vals = self.read_sync_form_values(cx);
        if vals.endpoint_url.is_empty() {
            self.sync_status = Some((crate::t!("sync.missing_endpoint_err").into_owned(), true));
            cx.notify();
            return;
        }
        if !is_valid_e2ee_passphrase(&vals.e2ee_passphrase) {
            self.sync_status = Some((crate::t!("sync.missing_e2ee_pass_err").into_owned(), true));
            cx.notify();
            return;
        }

        self.begin_sync_action(SyncBusyAction::SyncingBidirectional, &vals, cx);
        let engine = self.runtime.engine.clone();
        let data_dir = self.runtime.data_dir().to_path_buf();
        let creds_store = self.runtime.sync_credentials_store();
        let e2ee_bytes = Zeroizing::new(vals.e2ee_passphrase.as_bytes().to_vec());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let seeded_derived_key = creds_store
                        .load_with_cache()
                        .ok()
                        .flatten()
                        .and_then(|(_, _, k)| k);
                    let res = engine.sync_webdav_with_options(cbx_engine::WebDavSyncOptions {
                        endpoint_url: vals.endpoint_url,
                        username: vals.username,
                        password: vals.webdav_password,
                        remote_dir: vals.remote_dir,
                        e2ee_passphrase: e2ee_bytes,
                        direction: cbx_sync::SyncDirection::Bidirectional,
                        data_dir: &data_dir,
                        seeded_derived_key,
                    });
                    if let Ok(ref exec) = res
                        && let Some(ref new_key) = exec.updated_derived_key
                    {
                        let _ = creds_store.update_cached_derived_key(Some(new_key));
                    }
                    res
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let (mapped, rl_secs) = match &result {
                    Ok(exec) => (Ok(exec.report), None),
                    Err(err) => {
                        let rl = match err {
                            cbx_sync::SyncError::RateLimited {
                                retry_after_secs, ..
                            } => Some(*retry_after_secs),
                            _ => None,
                        };
                        (Err(err.to_string()), rl)
                    }
                };
                let record = view
                    .runtime
                    .record_manual_webdav_sync_outcome(mapped, rl_secs);
                view.cached_last_sync_status = Some(record);
                match result {
                    Ok(exec) => {
                        let report = exec.report;
                        view.refresh_tab_metrics(SettingsTab::StorageBackup);
                        view.runtime.notify_ui(UiEvent::HistoryUpdated);
                        view.runtime.notify_ui(UiEvent::UpdateStateChanged);
                        view.finish_sync_action(
                            crate::t!(
                                "sync.sync_ok",
                                pushed = report.pushed_events,
                                pulled = report.pulled_events
                            )
                            .into_owned(),
                            false,
                            false,
                            cx,
                        );
                    }
                    Err(err) => {
                        view.runtime.notify_ui(UiEvent::UpdateStateChanged);
                        view.finish_sync_action(err.to_string(), true, false, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Renders the section header and borderless Bento card for client-side E2EE WebDAV sync.
    pub(super) fn render_e2ee_webdav_sync_section(
        &self,
        cfg: &AppConfig,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let busy = self.sync_in_progress;
        let rt_toggle = Rc::clone(&self.runtime);

        let e2ee_badge = tone_badge(
            "Argon2id + XChaCha20",
            palette.accent_blue_soft,
            palette.accent_blue,
            SettingsTypography::BADGE_PX,
            FontWeight::MEDIUM,
            s,
        )
        .into_any_element();

        let banner_data = if busy {
            let key = self
                .sync_busy_action
                .unwrap_or(SyncBusyAction::SyncingBidirectional)
                .status_locale_key();
            Some((
                crate::i18n::translate(key).into_owned(),
                palette.accent_blue_soft,
                palette.accent_blue,
            ))
        } else {
            self.sync_status.as_ref().map(|(msg, is_err)| {
                let (bg, fg) = if *is_err {
                    (palette.accent_red_soft, palette.accent_red)
                } else {
                    (palette.accent_green_soft, palette.accent_green_ink)
                };
                (msg.clone(), bg, fg)
            })
        };

        let rt_cadence = Rc::clone(&self.runtime);
        let cadence_segments: Vec<(String, bool, SegmentClickHandler)> = WebDavSyncCadence::ALL
            .iter()
            .copied()
            .map(|preset| {
                let label = match preset {
                    WebDavSyncCadence::OnDemand => crate::t!("sync.cadence_on_demand"),
                    WebDavSyncCadence::PowerSaver => crate::t!("sync.cadence_power_saver"),
                    WebDavSyncCadence::Realtime => crate::t!("sync.cadence_realtime"),
                }
                .into_owned();
                let rt = Rc::clone(&rt_cadence);
                let handler: SegmentClickHandler = Rc::new(cx.listener(move |_, _, _, cx| {
                    rt.update_config(|c| c.webdav_sync_cadence = preset);
                    rt.notify_sync_config_changed();
                    cx.notify();
                }));
                (label, cfg.webdav_sync_cadence == preset, handler)
            })
            .collect();

        let cadence_sub = match cfg.webdav_sync_cadence {
            WebDavSyncCadence::OnDemand => crate::t!("sync.cadence_on_demand_sub"),
            WebDavSyncCadence::PowerSaver => crate::t!("sync.cadence_power_saver_sub"),
            WebDavSyncCadence::Realtime => crate::t!("sync.cadence_realtime_sub"),
        }
        .into_owned();

        let rt_summon = Rc::clone(&self.runtime);
        let schedule_row = div()
            .w_full()
            .rounded(px(spx(s, 8.0)))
            .bg(palette.bg_surface)
            .py(px(spx(s, 8.0)))
            .px(px(spx(s, 10.0)))
            .flex()
            .flex_col()
            .gap(px(spx(s, 7.0)))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(s, 8.0)))
                    .child(title_subtitle_stack(
                        crate::t!("sync.cadence_label").into_owned(),
                        Some(cadence_sub),
                        SettingsTitleStyle::Feature,
                        false,
                        s,
                        palette,
                    ))
                    .child(segmented_track_bar(
                        "sync-cadence-seg",
                        SegmentedTrackSpec::settings_compact(s),
                        bold_weight,
                        cadence_segments,
                        palette,
                    )),
            )
            .child(
                div()
                    .id("sync-pull-on-summon-toggle")
                    .debug_selector(|| "sync-pull-on-summon-toggle".to_owned())
                    .cursor_pointer()
                    .w_full()
                    .pt(px(spx(s, 6.0)))
                    .border_t_1()
                    .border_color(palette.divider_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(s, 8.0)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        reset_blind_drag_click_guard();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            rt_summon.update_config(|c| {
                                c.webdav_pull_on_summon = !c.webdav_pull_on_summon;
                            });
                            rt_summon.notify_sync_config_changed();
                            cx.notify();
                        }
                    }))
                    .child(title_subtitle_stack(
                        crate::t!("sync.pull_on_summon_label").into_owned(),
                        Some(crate::t!("sync.pull_on_summon_sub").into_owned()),
                        SettingsTitleStyle::Feature,
                        false,
                        s,
                        palette,
                    ))
                    .child(scaled_toggle_track(cfg.webdav_pull_on_summon, s, palette)),
            );

        let last_sync_summary = self
            .cached_last_sync_status
            .as_ref()
            .map(format_last_sync_summary);

        let card = bento_subcard(
            10.0,
            12.0,
            8.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .id("settings-e2ee-webdav-sync-card")
        .debug_selector(|| "settings-e2ee-webdav-sync-card".to_owned())
        .child(
            div()
                .w_full()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(spx(s, 10.0)))
                .child(title_subtitle_stack(
                    crate::t!("sync.card_title").into_owned(),
                    Some(crate::t!("sync.card_sub").into_owned()),
                    SettingsTitleStyle::Card,
                    false,
                    s,
                    palette,
                ))
                .child(
                    div()
                        .id("sync-enable-toggle")
                        .debug_selector(|| "sync-enable-toggle".to_owned())
                        .cursor_pointer()
                        .flex_shrink_0()
                        .rounded(px(spx(s, 7.0)))
                        .bg(palette.bg_surface)
                        .py(px(spx(s, 4.5)))
                        .px(px(spx(s, 8.5)))
                        .flex()
                        .items_center()
                        .gap(px(spx(s, 6.5)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            reset_blind_drag_click_guard();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !was_blind_drag_consumed() {
                                rt_toggle.update_config(|c| {
                                    c.webdav_sync_enabled = !c.webdav_sync_enabled;
                                });
                                rt_toggle.notify_sync_config_changed();
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .text_size(px(spx(s, SettingsTypography::CONTROL_LABEL_PX)))
                                .line_height(px(spx(s, SettingsTypography::CONTROL_LABEL_LH)))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_secondary)
                                .child(crate::t!("sync.enable_label").into_owned()),
                        )
                        .child(scaled_toggle_track(cfg.webdav_sync_enabled, s, palette)),
                ),
        )
        .child(recessed_input_slot(
            "sync-endpoint-shield",
            &self.sync_endpoint_input,
            28.0,
            SettingsTypography::CONTROL_LABEL_PX,
            true,
            None,
            s,
            palette,
        ))
        .child(two_col_row(
            recessed_input_slot(
                "sync-username-shield",
                &self.sync_username_input,
                28.0,
                SettingsTypography::CONTROL_LABEL_PX,
                false,
                None,
                s,
                palette,
            )
            .into_any_element(),
            recessed_input_slot(
                "sync-remote-dir-shield",
                &self.sync_remote_dir_input,
                28.0,
                SettingsTypography::CONTROL_LABEL_PX,
                true,
                None,
                s,
                palette,
            )
            .into_any_element(),
            7.0,
            s,
        ))
        .child(recessed_input_slot(
            "sync-webdav-pass-shield",
            &self.sync_webdav_pass_input,
            28.0,
            SettingsTypography::CONTROL_LABEL_PX,
            false,
            None,
            s,
            palette,
        ))
        .child(recessed_input_slot(
            "sync-e2ee-pass-shield",
            &self.sync_e2ee_pass_input,
            28.0,
            SettingsTypography::CONTROL_LABEL_PX,
            false,
            Some(e2ee_badge),
            s,
            palette,
        ))
        .child(schedule_row)
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 7.0)))
                .child(sync_card_btn(
                    "sync-save-creds-btn",
                    crate::t!("sync.save_creds_btn").into_owned(),
                    palette.bg_control_secondary,
                    palette.text_secondary,
                    FontWeight::MEDIUM,
                    busy,
                    false,
                    s,
                    cx.listener(|this, _, _, cx| this.save_sync_credentials_action(cx)),
                ))
                .child(sync_card_btn(
                    "sync-test-conn-btn",
                    crate::t!("sync.test_btn").into_owned(),
                    palette.accent_blue_soft,
                    palette.accent_blue,
                    bold_weight,
                    busy,
                    false,
                    s,
                    cx.listener(|this, _, _, cx| this.test_webdav_connection_action(cx)),
                ))
                .child(sync_card_btn(
                    "sync-run-now-btn",
                    crate::t!("sync.sync_now_btn").into_owned(),
                    palette.accent_blue,
                    palette.accent_on_primary,
                    bold_weight,
                    busy,
                    true,
                    s,
                    cx.listener(|this, _, _, cx| this.run_webdav_sync_now_action(cx)),
                )),
        )
        .when_some(banner_data, |el, (msg, bg, fg)| {
            el.child(
                status_banner(msg, bg, fg, s, true)
                    .id("sync-status-banner")
                    .debug_selector(|| "sync-status-banner".to_owned())
                    .font_weight(FontWeight::MEDIUM),
            )
        })
        .when_some(last_sync_summary, |el, (summary_text, is_err)| {
            let dot_color = if is_err {
                palette.accent_red
            } else {
                palette.accent_green
            };
            el.child(
                div()
                    .id("sync-last-run-summary")
                    .debug_selector(|| "sync-last-run-summary".to_owned())
                    .w_full()
                    .pt(px(spx(s, 2.0)))
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 6.0)))
                    .child(
                        div()
                            .size(px(spx(s, 6.0)))
                            .rounded_full()
                            .bg(dot_color)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(spx(s, SettingsTypography::CARD_SUBTITLE_PX)))
                            .line_height(px(spx(s, SettingsTypography::CARD_SUBTITLE_LH)))
                            .text_color(if is_err {
                                palette.accent_red
                            } else {
                                palette.text_tertiary
                            })
                            .truncate()
                            .child(summary_text),
                    ),
            )
        })
        .into_any_element();

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 7.0)))
            .child(sec_head(&crate::t!("sync.section_title"), None, s, palette))
            .child(card)
            .into_any_element()
    }

    #[cfg(test)]
    pub(crate) fn test_set_sync_form_inputs(
        &mut self,
        fields: (&str, &str, &str, &str, &str),
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (endpoint, username, remote_dir, webdav_pass, e2ee_pass) = fields;
        for (entity, val) in [
            (&self.sync_endpoint_input, endpoint),
            (&self.sync_username_input, username),
            (&self.sync_remote_dir_input, remote_dir),
            (&self.sync_webdav_pass_input, webdav_pass),
            (&self.sync_e2ee_pass_input, e2ee_pass),
        ] {
            entity.update(cx, |s, cx| s.set_value(val.to_owned(), window, cx));
        }
    }

    #[cfg(test)]
    pub(crate) fn test_sync_status(&self) -> Option<(String, bool)> {
        self.sync_status.clone()
    }

    #[cfg(test)]
    pub(crate) fn test_is_sync_in_progress(&self) -> bool {
        self.sync_in_progress
    }

    #[cfg(test)]
    pub(crate) fn test_sync_prefilled_secrets(&self, cx: &App) -> (String, String) {
        (
            self.sync_webdav_pass_input.read(cx).value().to_string(),
            self.sync_e2ee_pass_input.read(cx).value().to_string(),
        )
    }
}

pub(crate) fn format_relative_sync_age(timestamp_ms: i64, now_ms: i64) -> String {
    let diff_secs = now_ms.saturating_sub(timestamp_ms).max(0) / 1000;
    if diff_secs < 10 {
        crate::t!("sync.time_just_now").into_owned()
    } else if diff_secs < 60 {
        crate::t!("sync.time_secs_ago", n = diff_secs).into_owned()
    } else if diff_secs < 3600 {
        crate::t!("sync.time_mins_ago", n = diff_secs / 60).into_owned()
    } else if diff_secs < 86_400 {
        crate::t!("sync.time_hours_ago", n = diff_secs / 3600).into_owned()
    } else {
        crate::t!("sync.time_days_ago", n = diff_secs / 86_400).into_owned()
    }
}

pub(crate) fn format_last_sync_summary(record: &WebDavSyncStatusRecord) -> (String, bool) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(record.last_attempt_at_ms);
    let age = format_relative_sync_age(record.last_attempt_at_ms, now_ms);
    let trigger_label = match record.trigger {
        WebDavSyncTrigger::Manual => crate::t!("sync.trigger_manual"),
        WebDavSyncTrigger::AutoPeriodic => crate::t!("sync.trigger_periodic"),
        WebDavSyncTrigger::AutoMutation => crate::t!("sync.trigger_mutation"),
        WebDavSyncTrigger::PanelSummon => crate::t!("sync.trigger_summon"),
    };
    if let Some(ref err) = record.last_error {
        (
            crate::t!(
                "sync.last_run_err",
                time = age.as_str(),
                trigger = trigger_label.as_ref(),
                error = err.as_str()
            )
            .into_owned(),
            true,
        )
    } else {
        (
            crate::t!(
                "sync.last_run_ok",
                time = age.as_str(),
                trigger = trigger_label.as_ref(),
                pushed = record.pushed_events,
                pulled = record.pulled_events
            )
            .into_owned(),
            false,
        )
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "sync action button binds selector id, label, colors, weight, busy state, layout mode, scale, and callback"
)]
fn sync_card_btn(
    id: &'static str,
    label: String,
    bg: Hsla,
    fg: Hsla,
    weight: FontWeight,
    disabled: bool,
    fill_width: bool,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .when(!disabled, |el| {
            el.cursor_pointer().hover(|s| s.opacity(0.88))
        })
        .when(disabled, |el| el.opacity(0.52))
        .when(fill_width, |el| el.flex_1().min_w_0())
        .when(!fill_width, |el| el.flex_shrink_0())
        .h(px(spx(ui_scale, 27.0)))
        .px(px(spx(ui_scale, 11.0)))
        .rounded(px(spx(ui_scale, 7.0)))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(ui_scale, 10.2)))
        .line_height(px(spx(ui_scale, 14.0)))
        .font_weight(weight)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            cx.stop_propagation();
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(div().truncate().child(label))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e2ee_passphrase_validator_enforces_minimum_six_chars_and_bytes() {
        assert!(!is_valid_e2ee_passphrase(""));
        assert!(!is_valid_e2ee_passphrase("12345"));
        // Two 3-byte CJK characters equal 6 bytes but only 2 characters -> must reject (< 6 chars).
        assert!(!is_valid_e2ee_passphrase("加密"));
        assert!(is_valid_e2ee_passphrase("123456"));
        assert!(is_valid_e2ee_passphrase("端到端主口令"));
    }
}
