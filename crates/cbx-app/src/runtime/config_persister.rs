//! Serial `config.toml` persistence worker, pre-ingestion payload privacy filtering,
//! and localized Toast notification slots.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use cbx_engine::ConfigStore;
use cbx_model::{AppConfig, PlatformError};

pub use crate::daemon::shared::should_skip_captured_payload;

use super::{PendingToastSlot, UiEvent, UiWakeupSlot, trigger_ui_wakeup};

const CONFIG_FLUSH_TIMEOUT: Duration = Duration::from_secs(3);
const SHUTDOWN_CONFIG_FLUSH_TIMEOUT: Duration = Duration::from_millis(1500);

enum ConfigPersistMsg {
    Save { sync_startup: Option<bool> },
    SaveWindowState,
    Flush(mpsc::SyncSender<Result<(), String>>),
}

/// Single-threaded serial `config.toml` writer that always snapshots the latest in-memory
/// [`AppConfig`] before persisting, eliminating out-of-order stale overwrites across concurrent
/// settings or window updates and supporting deterministic shutdown flushing.
///
/// The background writer thread is spawned lazily on the first [`Self::schedule_save`] call so
/// short-lived UI workers that never mutate settings incur zero resident writer thread overhead.
#[derive(Clone)]
pub(crate) struct ConfigPersister {
    config_store: ConfigStore,
    config: Arc<ArcSwap<AppConfig>>,
    startup_sync: Arc<dyn Fn(bool) + Send + Sync>,
    tx: Arc<Mutex<Option<Sender<ConfigPersistMsg>>>>,
}

impl ConfigPersister {
    pub(crate) fn spawn(
        config_store: ConfigStore,
        config: Arc<ArcSwap<AppConfig>>,
        startup_sync: Arc<dyn Fn(bool) + Send + Sync>,
    ) -> Self {
        Self {
            config_store,
            config,
            startup_sync,
            tx: Arc::new(Mutex::new(None)),
        }
    }

    fn ensure_worker_tx(&self) -> Option<Sender<ConfigPersistMsg>> {
        let mut slot = self.tx.lock().ok()?;
        if let Some(existing) = slot.as_ref() {
            return Some(existing.clone());
        }
        let (tx, rx) = mpsc::channel::<ConfigPersistMsg>();
        let config_store = self.config_store.clone();
        let config = Arc::clone(&self.config);
        let startup_sync = Arc::clone(&self.startup_sync);
        let spawned = thread::Builder::new()
            .name("clipboardx-config-writer".to_owned())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut should_save_config = false;
                    let mut should_save_window = false;
                    let mut pending_startup: Option<bool> = None;
                    let mut flush_acks = Vec::new();

                    let mut consume = |msg: ConfigPersistMsg| match msg {
                        ConfigPersistMsg::Save { sync_startup } => {
                            should_save_config = true;
                            if sync_startup.is_some() {
                                pending_startup = sync_startup;
                            }
                        }
                        ConfigPersistMsg::SaveWindowState => {
                            should_save_window = true;
                        }
                        ConfigPersistMsg::Flush(ack) => {
                            flush_acks.push(ack);
                        }
                    };
                    consume(first);
                    while let Ok(extra) = rx.try_recv() {
                        consume(extra);
                    }

                    let mut persist_result: Result<(), String> = Ok(());
                    if should_save_config {
                        let latest = config.load();
                        if let Err(err) = config_store.save(&latest) {
                            tracing::warn!(error = %err, "serial config.toml persistence failed");
                            persist_result = Err(err.to_string());
                        }
                    } else if should_save_window {
                        let latest = config.load();
                        if let Err(err) = config_store.save_window_state(&latest.window) {
                            tracing::warn!(
                                error = %err,
                                "serial window-state.toml persistence failed"
                            );
                            persist_result = Err(err.to_string());
                        }
                    }
                    if let Some(enabled) = pending_startup {
                        startup_sync(enabled);
                    }
                    for ack in flush_acks {
                        let _ = ack.send(persist_result.clone());
                    }
                }
            });
        if spawned.is_ok() {
            *slot = Some(tx.clone());
            Some(tx)
        } else {
            None
        }
    }

    pub(crate) fn schedule_save(&self, sync_startup: Option<bool>) {
        if let Some(tx) = self.ensure_worker_tx() {
            let _ = tx.send(ConfigPersistMsg::Save { sync_startup });
        }
    }

    pub(crate) fn schedule_window_state_save(&self) {
        if let Some(tx) = self.ensure_worker_tx() {
            let _ = tx.send(ConfigPersistMsg::SaveWindowState);
        }
    }

    pub(crate) fn flush(&self) -> Result<(), String> {
        self.flush_with_timeout(CONFIG_FLUSH_TIMEOUT)
    }

    /// Synchronously flushes any queued dirty `config.toml` snapshot within a bounded `1500ms`
    /// shutdown budget and returns the persistence outcome.
    pub(crate) fn flush_now(&self) -> Result<(), String> {
        self.flush_with_timeout(SHUTDOWN_CONFIG_FLUSH_TIMEOUT)
    }

    fn flush_with_timeout(&self, timeout: Duration) -> Result<(), String> {
        let Some(tx) = self.tx.lock().ok().and_then(|slot| slot.clone()) else {
            return Ok(());
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        tx.send(ConfigPersistMsg::Flush(ack_tx))
            .map_err(|_| "config persistence worker channel closed".to_owned())?;
        match ack_rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err("config persistence flush timed out".to_owned())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err("config persistence worker disconnected".to_owned())
            }
        }
    }

    #[cfg(test)]
    fn is_worker_spawned(&self) -> bool {
        self.tx.lock().is_ok_and(|slot| slot.is_some())
    }
}

/// Maps actionable cross-platform paste / autofill restriction errors to localized Toast copy.
pub fn toast_message_for_platform_error(err: &PlatformError) -> Option<String> {
    match err {
        PlatformError::ElevatedTargetBlocked => {
            Some(crate::t!("toast.paste_elevated_blocked").into_owned())
        }
        PlatformError::SecureInputBlocked => {
            Some(crate::t!("toast.paste_secure_input_blocked").into_owned())
        }
        PlatformError::AccessibilityPermissionDenied => {
            Some(crate::t!("toast.paste_accessibility_denied").into_owned())
        }
        _ => None,
    }
}

pub(super) const PENDING_TOAST_TTL: Duration = Duration::from_secs(2);

pub(super) fn push_toast_to_slot(
    slot: &PendingToastSlot,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
    message: String,
) {
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((message, Instant::now()));
    }
    let _ = ui_tx.send(UiEvent::ToastUpdated);
    trigger_ui_wakeup(ui_wakeup);
}

pub(super) fn take_fresh_toast_from_slot(
    slot: &PendingToastSlot,
    now: Instant,
    ttl: Duration,
) -> Option<String> {
    let entry = slot.lock().ok().and_then(|mut guard| guard.take())?;
    if now.saturating_duration_since(entry.1) <= ttl {
        Some(entry.0)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbx_model::ClipboardPayload;

    #[test]
    fn serial_config_persister_always_writes_latest_snapshot_in_order() {
        let dir = std::env::temp_dir().join(format!(
            "cbx_serial_cfg_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let cfg_path = dir.join("config.toml");
        let store = ConfigStore::new(cfg_path);
        let shared = Arc::new(ArcSwap::from_pointee(AppConfig::default()));
        let persister =
            ConfigPersister::spawn(store.clone(), Arc::clone(&shared), Arc::new(|_| {}));
        assert!(!persister.is_worker_spawned());
        assert!(persister.flush_now().is_ok());
        assert!(!persister.is_worker_spawned());

        for step in 1..=25u32 {
            let mut next = (**shared.load()).clone();
            next.local.vault_timeout_minutes = step;
            next.portable.show_tray_icon = step % 2 == 1;
            shared.store(Arc::new(next));
            persister.schedule_save(None);
        }
        assert!(persister.is_worker_spawned());
        assert!(persister.flush_now().is_ok());

        let loaded = store.load_or_default().ok();
        assert!(loaded.is_some());
        if let Some(cfg) = loaded {
            assert_eq!(cfg.local.vault_timeout_minutes, 25);
            assert!(cfg.portable.show_tray_icon);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn payload_privacy_filter_skips_secrets_and_ignore_regex_rules() {
        let mut cfg = AppConfig::default();
        let secret = ClipboardPayload::Text {
            plain: "ghp_1234567890abcdefghij1234567890abcd".to_owned(),
        };
        assert!(should_skip_captured_payload(&secret, &cfg));

        cfg.portable.filter_sensitive_secrets = false;
        assert!(!should_skip_captured_payload(&secret, &cfg));

        cfg.portable.filter_sensitive_secrets = true;
        assert!(should_skip_captured_payload(&secret, &cfg));

        let ordinary = ClipboardPayload::Text {
            plain: "INTERNAL_TOKEN_999".to_owned(),
        };
        assert!(!should_skip_captured_payload(&ordinary, &cfg));

        cfg.portable.ignore_regex_rules = vec![r"^INTERNAL_TOKEN_\d+$".to_owned()];
        assert!(should_skip_captured_payload(&ordinary, &cfg));
    }

    #[test]
    fn platform_paste_errors_map_to_localized_toast_messages() {
        crate::i18n::set_locale("zh-CN");
        let elevated_zh = toast_message_for_platform_error(&PlatformError::ElevatedTargetBlocked);
        assert!(elevated_zh.as_deref().is_some_and(|s| s.contains("管理员")));
        let secure_zh = toast_message_for_platform_error(&PlatformError::SecureInputBlocked);
        assert!(secure_zh.as_deref().is_some_and(|s| s.contains("安全")));
        let ax_zh = toast_message_for_platform_error(&PlatformError::AccessibilityPermissionDenied);
        assert!(ax_zh.as_deref().is_some_and(|s| s.contains("辅助功能")));

        crate::i18n::set_locale("en-US");
        let elevated_en = toast_message_for_platform_error(&PlatformError::ElevatedTargetBlocked);
        assert!(
            elevated_en
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains("elevated"))
        );
        let secure_en = toast_message_for_platform_error(&PlatformError::SecureInputBlocked);
        assert!(
            secure_en
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains("secure"))
        );
        let ax_en = toast_message_for_platform_error(&PlatformError::AccessibilityPermissionDenied);
        assert!(
            ax_en
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains("accessibility"))
        );
        assert!(toast_message_for_platform_error(&PlatformError::Window("other".into())).is_none());
        crate::i18n::set_locale("zh-CN");
    }

    #[test]
    fn pending_toast_slot_expires_stale_messages_after_ttl() {
        let slot: PendingToastSlot = Arc::new(std::sync::Mutex::new(None));
        let t0 = Instant::now();
        if let Ok(mut g) = slot.lock() {
            *g = Some(("fresh".to_owned(), t0));
        }
        assert_eq!(
            take_fresh_toast_from_slot(&slot, t0 + Duration::from_millis(500), PENDING_TOAST_TTL),
            Some("fresh".to_owned())
        );

        if let Ok(mut g) = slot.lock() {
            *g = Some(("stale".to_owned(), t0));
        }
        assert_eq!(
            take_fresh_toast_from_slot(
                &slot,
                t0 + PENDING_TOAST_TTL + Duration::from_millis(1),
                PENDING_TOAST_TTL
            ),
            None
        );
    }

    #[test]
    fn counterexample_config_persister_flush_surfaces_disk_save_failure() {
        let blocker = std::env::temp_dir().join(format!(
            "cbx_cfg_blocker_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        assert!(std::fs::write(&blocker, b"not-a-directory").is_ok());

        let store = ConfigStore::new(blocker.join("config.toml"));
        let cfg = Arc::new(ArcSwap::from_pointee(AppConfig::default()));
        let persister = ConfigPersister::spawn(store, cfg, Arc::new(|_| {}));
        persister.schedule_save(None);
        let flush_res = persister.flush();
        assert!(
            flush_res.is_err(),
            "flush must return Err when config.toml cannot be persisted"
        );

        let _ = std::fs::remove_file(&blocker);
    }
}
