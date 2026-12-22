//! Client-side E2EE WebDAV synchronization Bento preference card inside Storage & Backup settings.
//!
//! Persists non-secret endpoint/username/directory settings in `AppConfig` while isolating the
//! WebDAV application password and Argon2id E2EE master passphrase strictly inside
//! [`cbx_runtime::runtime::SyncCredentialsStore`]. All network probes and incremental push/pull runs
//! execute asynchronously on `cx.background_executor()` off the GPUI UI thread.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{AppConfig, LayoutSpec, SettingsTab, StorageError, WebDavSyncCadence};
use cbx_sync::{WebDavSyncStatusRecord, WebDavSyncTrigger};
use cbx_ui_primitives::{
    ThemePalette, reset_blind_drag_click_guard, scaled_toggle_track, was_blind_drag_consumed,
};
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, FontWeight, MouseButton, Window, div, px};
use zeroize::Zeroizing;

use cbx_runtime::runtime::UiEvent;

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SegmentedTrackSpec, SettingsTitleStyle, SettingsTypography, bento_subcard,
    bento_switch_card, card_action_btn, recessed_input_slot, sec_head, segmented_track_bar,
    set_input_placeholder, spx, status_banner, title_subtitle_stack, tone_badge, two_col_row,
};

const DEFAULT_WEBDAV_REMOTE_DIR: &str = "ClipboardX-Sync";
const MIN_E2EE_PASSPHRASE_CHARS: usize = 8;
const MIN_E2EE_PASSPHRASE_BYTES: usize = 8;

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
    cfg: &AppConfig,
    window: &mut Window,
    cx: &mut Context<'_, SettingsView>,
) -> SyncInputEntities {
    // Keep secret password fields empty until the user actually visits Storage & Backup so
    // opening Settings never decrypts WebDAV or E2EE passphrases into resident UI memory eagerly.
    SyncInputEntities {
        endpoint: new_prefilled_input(
            cbx_runtime::t!("sync.endpoint_placeholder").into_owned(),
            Some(&cfg.local.webdav_endpoint_url),
            false,
            window,
            cx,
        ),
        username: new_prefilled_input(
            cbx_runtime::t!("sync.username_placeholder").into_owned(),
            Some(&cfg.local.webdav_username),
            false,
            window,
            cx,
        ),
        remote_dir: new_prefilled_input(
            cbx_runtime::t!("sync.remote_dir_placeholder").into_owned(),
            Some(&cfg.local.webdav_remote_dir),
            false,
            window,
            cx,
        ),
        webdav_pass: new_prefilled_input(
            cbx_runtime::t!("sync.password_placeholder").into_owned(),
            None,
            true,
            window,
            cx,
        ),
        e2ee_pass: new_prefilled_input(
            cbx_runtime::t!("sync.e2ee_pass_placeholder").into_owned(),
            None,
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

fn sync_credentials_already_saved(
    creds_store: &cbx_runtime::runtime::SyncCredentialsStore,
    webdav_password: &str,
    e2ee_passphrase: &[u8],
) -> bool {
    creds_store.load().ok().flatten().is_some_and(|(pw, e2ee)| {
        pw.as_str() == webdav_password && e2ee.as_slice() == e2ee_passphrase
    })
}

fn matches_saved_legacy_e2ee_passphrase(
    creds_store: &cbx_runtime::runtime::SyncCredentialsStore,
    passphrase: &str,
) -> bool {
    creds_store.load().ok().flatten().is_some_and(|(_, saved)| {
        saved.len() >= cbx_storage::MIN_LEGACY_AEAD_PASSPHRASE_BYTES
            && saved.as_slice() == passphrase.as_bytes()
    })
}

fn persist_sync_credentials_if_changed(
    creds_store: &cbx_runtime::runtime::SyncCredentialsStore,
    webdav_password: &str,
    e2ee_passphrase: &[u8],
) -> Result<bool, StorageError> {
    if sync_credentials_already_saved(creds_store, webdav_password, e2ee_passphrase) {
        return Ok(false);
    }
    creds_store.save(webdav_password, e2ee_passphrase)?;
    Ok(true)
}

fn persist_webdav_credentials_after_connection_test(
    creds_store: &cbx_runtime::runtime::SyncCredentialsStore,
    webdav_password: &str,
    form_e2ee_passphrase: &str,
) -> Result<bool, StorageError> {
    let e2ee_passphrase = if form_e2ee_passphrase.is_empty() {
        match creds_store.load()? {
            Some((_, existing)) if !existing.is_empty() => existing,
            _ => return Ok(false),
        }
    } else if is_valid_e2ee_passphrase(form_e2ee_passphrase) {
        Zeroizing::new(form_e2ee_passphrase.as_bytes().to_vec())
    } else {
        match creds_store.load()? {
            Some((_, existing))
                if existing.len() >= cbx_storage::MIN_LEGACY_AEAD_PASSPHRASE_BYTES
                    && existing.as_slice() == form_e2ee_passphrase.as_bytes() =>
            {
                existing
            }
            _ => return Ok(false),
        }
    };
    if creds_store.load()?.is_some_and(|(pw, e2ee)| {
        pw.as_str() == webdav_password && e2ee.as_slice() == e2ee_passphrase.as_slice()
    }) {
        return Ok(false);
    }
    creds_store.save(webdav_password, &e2ee_passphrase)?;
    Ok(true)
}

/// Optional busy banner and last-run summary rendered at the bottom of the sync card.
struct SyncStatusElements {
    banner: Option<AnyElement>,
    last_summary: Option<AnyElement>,
}

impl SettingsView {
    pub(super) fn refresh_sync_locale_placeholders(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        for (input, key) in [
            (&self.sync.endpoint_input, "sync.endpoint_placeholder"),
            (&self.sync.username_input, "sync.username_placeholder"),
            (&self.sync.remote_dir_input, "sync.remote_dir_placeholder"),
            (&self.sync.webdav_pass_input, "sync.password_placeholder"),
            (&self.sync.e2ee_pass_input, "sync.e2ee_pass_placeholder"),
        ] {
            set_input_placeholder(
                input,
                cbx_runtime::i18n::translate(key).into_owned(),
                window,
                cx,
            );
        }
    }

    pub(super) fn has_sync_ime_composition(&self, cx: &App) -> bool {
        self.sync
            .inputs()
            .into_iter()
            .any(|input| input.read(cx).is_composing())
    }

    pub(super) fn load_sync_secret_inputs_if_needed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.sync.credentials_loaded {
            return;
        }
        let loaded = self.runtime.load_sync_credentials().ok().flatten();
        if let Some((pw, e2ee_bytes)) = loaded {
            let webdav_pw = Zeroizing::new(pw.as_str().to_owned());
            let e2ee_pw = std::str::from_utf8(&e2ee_bytes)
                .ok()
                .map(|s| Zeroizing::new(s.to_owned()));
            if !webdav_pw.is_empty() {
                self.sync.webdav_pass_input.update(cx, |st, cx| {
                    st.set_value(webdav_pw.as_str().to_owned(), window, cx)
                });
            }
            if let Some(ref e2ee) = e2ee_pw
                && !e2ee.is_empty()
            {
                self.sync.e2ee_pass_input.update(cx, |st, cx| {
                    st.set_value(e2ee.as_str().to_owned(), window, cx)
                });
            }
        }
        self.sync.credentials_loaded = true;
    }

    fn read_sync_form_values(&self, cx: &App) -> SyncFormValues {
        let endpoint_url = self.sync.endpoint_input.read(cx).value().trim().to_owned();
        let username = self.sync.username_input.read(cx).value().trim().to_owned();
        let raw_dir = self
            .sync
            .remote_dir_input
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
            Zeroizing::new(self.sync.webdav_pass_input.read(cx).value().to_string());
        let e2ee_passphrase =
            Zeroizing::new(self.sync.e2ee_pass_input.read(cx).value().to_string());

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
            cfg.local.webdav_endpoint_url = vals.endpoint_url.clone();
            cfg.local.webdav_username = vals.username.clone();
            cfg.local.webdav_remote_dir = vals.remote_dir.clone();
        });
        self.runtime.notify_sync_config_changed();
        self.sync.in_progress = true;
        self.sync.busy_action = Some(action);
        self.sync.activity_guard = Some(self.runtime.enter_sync_operation());
        self.sync.status = None;
        cx.notify();
    }

    fn finish_sync_action(
        &mut self,
        msg: String,
        is_err: bool,
        show_toast: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.sync.in_progress = false;
        self.sync.busy_action = None;
        self.sync.activity_guard = None;
        self.sync.status = Some((msg.clone(), is_err));
        if show_toast {
            self.show_feedback_toast(msg, is_err, cx);
        }
        cx.notify();
    }

    pub(super) fn save_sync_credentials_action(&mut self, cx: &mut Context<'_, Self>) {
        if self.sync.in_progress || self.has_sync_ime_composition(cx) {
            return;
        }
        let vals = self.read_sync_form_values(cx);
        let creds_store = self.runtime.sync_credentials_store();
        if !vals.e2ee_passphrase.is_empty()
            && !is_valid_e2ee_passphrase(&vals.e2ee_passphrase)
            && !matches_saved_legacy_e2ee_passphrase(&creds_store, &vals.e2ee_passphrase)
        {
            self.sync.status = Some((
                cbx_runtime::t!("sync.missing_e2ee_pass_err").into_owned(),
                true,
            ));
            cx.notify();
            return;
        }

        self.begin_sync_action(SyncBusyAction::SavingCredentials, &vals, cx);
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
                        cbx_runtime::t!("sync.creds_saved_ok").into_owned(),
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
        if self.sync.in_progress || self.has_sync_ime_composition(cx) {
            return;
        }
        let vals = self.read_sync_form_values(cx);
        if vals.endpoint_url.is_empty() {
            self.sync.status = Some((
                cbx_runtime::t!("sync.missing_endpoint_err").into_owned(),
                true,
            ));
            cx.notify();
            return;
        }

        self.begin_sync_action(SyncBusyAction::TestingConnection, &vals, cx);
        let engine = self.runtime.engine.clone();
        let creds_store = self.runtime.sync_credentials_store();
        let webdav_password_for_save = vals.webdav_password.clone();
        let e2ee_passphrase_for_save = vals.e2ee_passphrase.clone();
        cx.spawn(async move |this, cx| {
            let (result, save_result) = cx
                .background_executor()
                .spawn(async move {
                    let result = engine.test_webdav_connection(
                        vals.endpoint_url,
                        vals.username,
                        vals.webdav_password,
                        vals.remote_dir,
                    );
                    let save_result = if result.is_ok() {
                        persist_webdav_credentials_after_connection_test(
                            &creds_store,
                            &webdav_password_for_save,
                            &e2ee_passphrase_for_save,
                        )
                    } else {
                        Ok(false)
                    };
                    (result, save_result)
                })
                .await;
            let _ = this.update(cx, |view, cx| match (result, save_result) {
                (Err(err), _) => view.finish_sync_action(err.to_string(), true, true, cx),
                (Ok(()), Ok(true)) => {
                    view.runtime.invalidate_webdav_sync_caches();
                    view.finish_sync_action(
                        cbx_runtime::t!("sync.test_ok_saved").into_owned(),
                        false,
                        true,
                        cx,
                    )
                }
                (Ok(()), Ok(false)) => view.finish_sync_action(
                    cbx_runtime::t!("sync.test_ok").into_owned(),
                    false,
                    true,
                    cx,
                ),
                (Ok(()), Err(err)) => view.finish_sync_action(
                    cbx_runtime::t!("sync.test_ok_creds_save_failed", error = err.to_string())
                        .into_owned(),
                    true,
                    true,
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(super) fn run_webdav_sync_now_action(&mut self, cx: &mut Context<'_, Self>) {
        if self.sync.in_progress || self.has_sync_ime_composition(cx) {
            return;
        }
        let vals = self.read_sync_form_values(cx);
        if vals.endpoint_url.is_empty() {
            self.sync.status = Some((
                cbx_runtime::t!("sync.missing_endpoint_err").into_owned(),
                true,
            ));
            cx.notify();
            return;
        }
        let creds_store = self.runtime.sync_credentials_store();
        if !is_valid_e2ee_passphrase(&vals.e2ee_passphrase)
            && !matches_saved_legacy_e2ee_passphrase(&creds_store, &vals.e2ee_passphrase)
        {
            self.sync.status = Some((
                cbx_runtime::t!("sync.missing_e2ee_pass_err").into_owned(),
                true,
            ));
            cx.notify();
            return;
        }

        self.begin_sync_action(SyncBusyAction::SyncingBidirectional, &vals, cx);
        let engine = self.runtime.engine.clone();
        let data_dir = self.runtime.data_dir().to_path_buf();
        let e2ee_bytes = Zeroizing::new(vals.e2ee_passphrase.as_bytes().to_vec());
        let save_password = vals.webdav_password.clone();
        let save_e2ee = e2ee_bytes.clone();
        cx.spawn(async move |this, cx| {
            let (result, save_result) = cx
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
                    let save_result = if res.is_ok() {
                        persist_sync_credentials_if_changed(
                            &creds_store,
                            &save_password,
                            save_e2ee.as_slice(),
                        )
                    } else {
                        Ok(false)
                    };
                    if let Ok(ref exec) = res
                        && let Some(ref new_key) = exec.updated_derived_key
                    {
                        let _ = creds_store.update_cached_derived_key(Some(new_key));
                    }
                    (res, save_result)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let record = view
                    .runtime
                    .record_manual_webdav_sync_outcome(result.as_ref().map(|exec| exec.report));
                view.sync.cached_last_status = Some(record);
                match (result, save_result) {
                    (Ok(exec), save_result) => {
                        let report = exec.report;
                        let credentials_saved = matches!(save_result, Ok(true));
                        if credentials_saved {
                            view.runtime.notify_sync_config_changed();
                        }
                        view.refresh_tab_metrics(SettingsTab::StorageBackup);
                        view.runtime.notify_ui(UiEvent::HistoryUpdated);
                        view.runtime.notify_ui(UiEvent::UpdateStateChanged);
                        match save_result {
                            Ok(_) => {
                                let message = if credentials_saved {
                                    cbx_runtime::t!(
                                        "sync.sync_ok_saved",
                                        pushed = report.pushed_events,
                                        pulled = report.pulled_events
                                    )
                                } else {
                                    cbx_runtime::t!(
                                        "sync.sync_ok",
                                        pushed = report.pushed_events,
                                        pulled = report.pulled_events
                                    )
                                };
                                view.finish_sync_action(message.into_owned(), false, false, cx);
                            }
                            Err(err) => {
                                let message = cbx_runtime::t!(
                                    "sync.sync_ok_creds_save_failed",
                                    pushed = report.pushed_events,
                                    pulled = report.pulled_events,
                                    error = err.to_string()
                                );
                                view.finish_sync_action(message.into_owned(), true, true, cx);
                            }
                        }
                    }
                    (Err(err), _) => {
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
        let busy = self.sync.in_progress;

        let e2ee_badge = tone_badge(
            "Argon2id + XChaCha20",
            palette.accent_blue_soft,
            palette.accent_blue,
            SettingsTypography::BADGE_PX,
            FontWeight::MEDIUM,
            s,
        )
        .into_any_element();

        let cadence_card = self.render_sync_cadence_card(cfg, s, bold_weight, palette, cx);

        let rt_summon = Rc::clone(&self.runtime);
        let pull_on_summon_card = bento_switch_card(
            "sync-pull-on-summon-toggle",
            &cbx_runtime::t!("sync.pull_on_summon_label"),
            &cbx_runtime::t!("sync.pull_on_summon_sub"),
            cfg.local.webdav_pull_on_summon,
            false,
            s,
            palette,
            cx.listener(move |_, _, _, cx| {
                rt_summon.update_config(|c| {
                    c.local.webdav_pull_on_summon = !c.local.webdav_pull_on_summon;
                });
                rt_summon.notify_sync_config_changed();
                cx.notify();
            }),
        );

        let status = self.build_sync_status_elements(busy, palette, s);
        let credentials_card = bento_subcard(
            SettingsTypography::CARD_PAD_Y,
            12.0,
            8.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .id("settings-e2ee-webdav-sync-card")
        .debug_selector(|| "settings-e2ee-webdav-sync-card".to_owned())
        .child(self.render_sync_enable_header(cfg, s, palette, cx))
        .child(recessed_input_slot(
            "sync-endpoint-shield",
            &self.sync.endpoint_input,
            27.0,
            SettingsTypography::CONTROL_LABEL_PX,
            true,
            None,
            s,
            palette,
        ))
        .child(two_col_row(
            recessed_input_slot(
                "sync-username-shield",
                &self.sync.username_input,
                27.0,
                SettingsTypography::CONTROL_LABEL_PX,
                false,
                None,
                s,
                palette,
            )
            .into_any_element(),
            recessed_input_slot(
                "sync-remote-dir-shield",
                &self.sync.remote_dir_input,
                27.0,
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
            &self.sync.webdav_pass_input,
            27.0,
            SettingsTypography::CONTROL_LABEL_PX,
            false,
            None,
            s,
            palette,
        ))
        .child(recessed_input_slot(
            "sync-e2ee-pass-shield",
            &self.sync.e2ee_pass_input,
            27.0,
            SettingsTypography::CONTROL_LABEL_PX,
            false,
            Some(e2ee_badge),
            s,
            palette,
        ))
        .child(self.render_sync_action_buttons(busy, bold_weight, s, palette, cx))
        .when_some(status.banner, |el, banner| el.child(banner))
        .when_some(status.last_summary, |el, summary| el.child(summary))
        .into_any_element();

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 8.0)))
            .child(sec_head(
                &cbx_runtime::t!("sync.section_title"),
                None,
                s,
                palette,
            ))
            .child(credentials_card)
            .child(cadence_card)
            .child(pull_on_summon_card)
            .into_any_element()
    }

    /// Renders the sync cadence selector subcard and its explanatory subtitle.
    fn render_sync_cadence_card(
        &self,
        cfg: &AppConfig,
        s: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_cadence = Rc::clone(&self.runtime);
        let cadence_segments: Vec<(String, bool, SegmentClickHandler)> = WebDavSyncCadence::ALL
            .iter()
            .copied()
            .map(|preset| {
                let label = match preset {
                    WebDavSyncCadence::OnDemand => cbx_runtime::t!("sync.cadence_on_demand"),
                    WebDavSyncCadence::PowerSaver => cbx_runtime::t!("sync.cadence_power_saver"),
                    WebDavSyncCadence::Realtime => cbx_runtime::t!("sync.cadence_realtime"),
                }
                .into_owned();
                let rt = Rc::clone(&rt_cadence);
                let handler: SegmentClickHandler = Rc::new(cx.listener(move |_, _, _, cx| {
                    rt.update_config(|c| c.local.webdav_sync_cadence = preset);
                    rt.notify_sync_config_changed();
                    cx.notify();
                }));
                (label, cfg.local.webdav_sync_cadence == preset, handler)
            })
            .collect();

        let cadence_sub = match cfg.local.webdav_sync_cadence {
            WebDavSyncCadence::OnDemand => cbx_runtime::t!("sync.cadence_on_demand_sub"),
            WebDavSyncCadence::PowerSaver => cbx_runtime::t!("sync.cadence_power_saver_sub"),
            WebDavSyncCadence::Realtime => cbx_runtime::t!("sync.cadence_realtime_sub"),
        }
        .into_owned();

        bento_subcard(
            SettingsTypography::CARD_PAD_Y,
            12.0,
            8.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .id("sync-cadence-card")
        .debug_selector(|| "sync-cadence-card".to_owned())
        .child(title_subtitle_stack(
            cbx_runtime::t!("sync.cadence_label").into_owned(),
            Some(cadence_sub),
            SettingsTitleStyle::Card,
            false,
            s,
            palette,
        ))
        .child(segmented_track_bar(
            "sync-cadence-seg",
            SegmentedTrackSpec::settings_full_width(s),
            bold_weight,
            cadence_segments,
            palette,
        ))
        .into_any_element()
    }

    /// Renders the credentials card header with title, subtitle, and the enable toggle.
    fn render_sync_enable_header(
        &self,
        cfg: &AppConfig,
        s: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_toggle = Rc::clone(&self.runtime);
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(s, 10.0)))
            .child(title_subtitle_stack(
                cbx_runtime::t!("sync.card_title").into_owned(),
                Some(cbx_runtime::t!("sync.card_sub").into_owned()),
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
                    .py(px(spx(s, 2.0)))
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 7.0)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        reset_blind_drag_click_guard();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            rt_toggle.update_config(|c| {
                                c.local.webdav_sync_enabled = !c.local.webdav_sync_enabled;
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
                            .child(cbx_runtime::t!("sync.enable_label").into_owned()),
                    )
                    .child(scaled_toggle_track(
                        cfg.local.webdav_sync_enabled,
                        s,
                        palette,
                    )),
            )
            .into_any_element()
    }

    /// Renders the save, test connection, and sync-now action button row.
    fn render_sync_action_buttons(
        &self,
        busy: bool,
        bold_weight: FontWeight,
        s: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(spx(s, 7.0)))
            .child(card_action_btn(
                "sync-save-creds-btn",
                &cbx_runtime::t!("sync.save_creds_btn"),
                27.0,
                10.0,
                SettingsTypography::CONTROL_LABEL_PX,
                palette.bg_control_secondary,
                palette.text_primary,
                FontWeight::MEDIUM,
                busy,
                true,
                s,
                cx.listener(|this, _, _, cx| this.save_sync_credentials_action(cx)),
            ))
            .child(card_action_btn(
                "sync-test-conn-btn",
                &cbx_runtime::t!("sync.test_btn"),
                27.0,
                10.0,
                SettingsTypography::CONTROL_LABEL_PX,
                palette.bg_control_secondary,
                palette.text_primary,
                FontWeight::MEDIUM,
                busy,
                true,
                s,
                cx.listener(|this, _, _, cx| this.test_webdav_connection_action(cx)),
            ))
            .child(card_action_btn(
                "sync-run-now-btn",
                &cbx_runtime::t!("sync.sync_now_btn"),
                27.0,
                10.0,
                SettingsTypography::CONTROL_LABEL_PX,
                palette.accent_blue,
                palette.accent_on_primary,
                bold_weight,
                busy,
                true,
                s,
                cx.listener(|this, _, _, cx| this.run_webdav_sync_now_action(cx)),
            ))
            .into_any_element()
    }

    /// Builds the optional busy/status banner and last-run summary elements for the card.
    fn build_sync_status_elements(
        &self,
        busy: bool,
        palette: &ThemePalette,
        s: f32,
    ) -> SyncStatusElements {
        let banner_data = if busy {
            let key = self
                .sync
                .busy_action
                .unwrap_or(SyncBusyAction::SyncingBidirectional)
                .status_locale_key();
            Some((
                cbx_runtime::i18n::translate(key).into_owned(),
                palette.accent_blue_soft,
                palette.accent_blue,
            ))
        } else {
            self.sync.status.as_ref().map(|(msg, is_err)| {
                let (bg, fg) = if *is_err {
                    (palette.accent_red_soft, palette.accent_red)
                } else {
                    (palette.accent_green_soft, palette.accent_green_ink)
                };
                (msg.clone(), bg, fg)
            })
        };
        let banner = banner_data.map(|(msg, bg, fg)| {
            status_banner(msg, bg, fg, s, true)
                .id("sync-status-banner")
                .debug_selector(|| "sync-status-banner".to_owned())
                .font_weight(FontWeight::MEDIUM)
                .into_any_element()
        });
        let last_sync_summary = self
            .sync
            .cached_last_status
            .as_ref()
            .map(format_last_sync_summary);
        let last_summary = last_sync_summary.map(|(summary_text, is_err)| {
            let dot_color = if is_err {
                palette.accent_red
            } else {
                palette.accent_green
            };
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
                )
                .into_any_element()
        });
        SyncStatusElements {
            banner,
            last_summary,
        }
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
            (&self.sync.endpoint_input, endpoint),
            (&self.sync.username_input, username),
            (&self.sync.remote_dir_input, remote_dir),
            (&self.sync.webdav_pass_input, webdav_pass),
            (&self.sync.e2ee_pass_input, e2ee_pass),
        ] {
            entity.update(cx, |s, cx| s.set_value(val.to_owned(), window, cx));
        }
    }

    #[cfg(test)]
    pub(crate) fn test_sync_status(&self) -> Option<(String, bool)> {
        self.sync.status.clone()
    }

    #[cfg(test)]
    pub(crate) fn test_is_sync_in_progress(&self) -> bool {
        self.sync.in_progress
    }

    #[cfg(test)]
    pub(crate) fn test_sync_prefilled_secrets(&self, cx: &App) -> (String, String) {
        (
            self.sync.webdav_pass_input.read(cx).value().to_string(),
            self.sync.e2ee_pass_input.read(cx).value().to_string(),
        )
    }
}

pub(crate) fn format_relative_sync_age(timestamp_ms: i64, now_ms: i64) -> String {
    let diff_secs = now_ms.saturating_sub(timestamp_ms).max(0) / 1000;
    if diff_secs < 10 {
        cbx_runtime::t!("sync.time_just_now").into_owned()
    } else if diff_secs < 60 {
        cbx_runtime::t!("sync.time_secs_ago", n = diff_secs).into_owned()
    } else if diff_secs < 3600 {
        cbx_runtime::t!("sync.time_mins_ago", n = diff_secs / 60).into_owned()
    } else if diff_secs < 86_400 {
        cbx_runtime::t!("sync.time_hours_ago", n = diff_secs / 3600).into_owned()
    } else {
        cbx_runtime::t!("sync.time_days_ago", n = diff_secs / 86_400).into_owned()
    }
}

pub(crate) fn format_last_sync_summary(record: &WebDavSyncStatusRecord) -> (String, bool) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(record.last_attempt_at_ms);
    let age = format_relative_sync_age(record.last_attempt_at_ms, now_ms);
    let trigger_label = match record.trigger {
        WebDavSyncTrigger::Manual => cbx_runtime::t!("sync.trigger_manual"),
        WebDavSyncTrigger::AutoPeriodic => cbx_runtime::t!("sync.trigger_periodic"),
        WebDavSyncTrigger::AutoMutation => cbx_runtime::t!("sync.trigger_mutation"),
        WebDavSyncTrigger::PanelSummon => cbx_runtime::t!("sync.trigger_summon"),
    };
    if let Some(ref err) = record.last_error {
        (
            cbx_runtime::t!(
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
            cbx_runtime::t!(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e2ee_passphrase_validator_enforces_minimum_six_chars_and_bytes() {
        assert!(!is_valid_e2ee_passphrase(""));
        assert!(!is_valid_e2ee_passphrase("12345"));
        // Two 3-byte CJK characters equal 6 bytes but only 2 characters -> must reject (< 6 chars).
        assert!(!is_valid_e2ee_passphrase("加密"));
        assert!(is_valid_e2ee_passphrase("12345678"));
        assert!(is_valid_e2ee_passphrase("端到端加密主口令"));
    }
}
