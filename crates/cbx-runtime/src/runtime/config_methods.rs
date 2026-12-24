//! Configuration mutation and window-geometry persistence methods of [`AppRuntime`].
//!
//! Moved verbatim from `runtime/mod.rs` to keep the composition root focused on bootstrap and
//! lifecycle orchestration; behavior is unchanged.

use std::sync::Arc;

use cbx_domain::AppConfig;

use super::host_client::ConfigSyncError;
use super::{AppRuntime, UiEvent};

impl AppRuntime {
    /// Blocks until any queued serial `config.toml` write has finished persisting to disk.
    pub fn flush_pending_config(&self) {
        if let Err(err) = self.config_persister.flush() {
            tracing::warn!(error = %err, "flush_pending_config failed");
        }
    }

    /// Lock-free load of the latest [`AppConfig`] snapshot.
    pub fn snapshot_config(&self) -> Arc<AppConfig> {
        self.config.load_full()
    }

    pub(super) fn mutate_config_locked<R>(
        &self,
        mutator: impl FnOnce(&mut AppConfig) -> R,
    ) -> (Arc<AppConfig>, R) {
        let _write_guard = self.config_write_lock.lock();
        let mut next = (**self.config.load()).clone();
        let outcome = mutator(&mut next);
        let next_arc = Arc::new(next);
        self.config.store(Arc::clone(&next_arc));
        (next_arc, outcome)
    }

    /// Mutates persistent settings atomically, persists `config.toml`, and syncs the daemon.
    pub fn update_config(&self, mutator: impl FnOnce(&mut AppConfig)) -> AppConfig {
        let previous_snapshot = self.snapshot_config();
        let (snapshot_arc, (prev_locale, prev_startup, prev_ocr_plugin)) = self
            .mutate_config_locked(|cfg| {
                let prev = (
                    cfg.portable.locale,
                    cfg.local.launch_at_startup,
                    cfg.local.active_ocr_plugin.clone(),
                );
                mutator(cfg);
                prev
            });
        let snapshot = (*snapshot_arc).clone();

        if snapshot.portable.locale != prev_locale {
            cbx_config::i18n::set_locale(snapshot.portable.locale.code());
            self.sync_tray_labels();
        }
        if snapshot.local.active_ocr_plugin != prev_ocr_plugin {
            self.ocr_worker.release_warm_worker();
            self.ocr_registry
                .refresh(snapshot.local.active_ocr_plugin.as_deref());
        }
        self.capture_gate.update_from_config(&snapshot);
        self.platform
            .sync_user_app_paste_rules(&self.paths.data_dir, &snapshot.portable.app_paste_rules);
        let _ = self.engine.update_config(snapshot.clone());
        self.notify_ui(UiEvent::ConfigUpdated);

        let sync_startup = (snapshot.local.launch_at_startup != prev_startup)
            .then_some(snapshot.local.launch_at_startup);
        match self.save_config_and_sync_daemon_checked(sync_startup, None) {
            Ok(()) => snapshot,
            Err(ConfigSyncError::PersistFailed(err)) => {
                // Nothing reached disk or daemon; reverting memory is exact.
                tracing::warn!(error = %err, "failed to persist configuration update");
                self.push_toast(err);
                self.rollback_config_update(&previous_snapshot, &snapshot);
                (*previous_snapshot).clone()
            }
            Err(ConfigSyncError::AckUncertain(err)) => {
                // Disk/daemon may already reflect the change; keep memory aligned with disk.
                tracing::warn!(error = %err, "config persisted but daemon reload ACK uncertain");
                self.push_toast(err);
                snapshot
            }
        }
    }

    pub(super) fn save_config_and_sync_daemon_checked(
        &self,
        sync_startup: Option<bool>,
        required_hotkey_slot: Option<&str>,
    ) -> Result<(), ConfigSyncError> {
        self.config_persister.schedule_save(sync_startup);
        self.host
            .sync_config_reloaded(&self.config_persister, required_hotkey_slot)
    }

    pub(super) fn save_window_state_and_sync_daemon(&self) {
        self.config_persister.schedule_window_state_save();
        if let Err(err) = self.host.sync_config_reloaded(&self.config_persister, None) {
            tracing::warn!(error = %err, "failed to persist or synchronize window state update");
        }
    }

    /// Updates user-defined per-application paste rules and refreshes the quirk engine.
    pub fn mutate_app_paste_rules(&self, mutator: impl FnOnce(&mut Vec<cbx_domain::AppPasteRule>)) {
        self.update_config(|cfg| mutator(&mut cfg.portable.app_paste_rules));
    }

    pub fn set_compact_mode(&self, compact: bool) {
        if self.config.load().window.is_compact_mode == compact {
            return;
        }
        let (next_arc, should_save) = self.mutate_config_locked(|cfg| {
            cfg.window.is_compact_mode = compact;
            cfg.portable.remember_compact_mode
        });
        let _ = self.engine.update_config((*next_arc).clone());
        if should_save {
            self.save_window_state_and_sync_daemon();
        }
    }

    /// Silently persists the last manually dragged panel origin into `window-state.toml`.
    pub fn persist_window_origin(&self, origin: (i32, i32)) {
        if self.config.load().window.remembered_window_origin == Some(origin) {
            return;
        }
        let _ = self.mutate_config_locked(|cfg| cfg.window.remembered_window_origin = Some(origin));
        self.save_window_state_and_sync_daemon();
    }

    /// Silently persists the user's custom logical panel height into `window-state.toml`.
    pub fn persist_window_height(&self, height: Option<f32>) {
        let normalized = height
            .filter(|h| h.is_finite())
            .map(AppConfig::clamp_window_height);
        let unchanged = match (
            self.config.load().window.remembered_window_height,
            normalized,
        ) {
            (None, None) => true,
            (Some(a), Some(b)) => (a - b).abs() < 0.5,
            _ => false,
        };
        if unchanged {
            return;
        }
        let _ = self.mutate_config_locked(|cfg| cfg.window.remembered_window_height = normalized);
        self.save_window_state_and_sync_daemon();
    }

    /// Silently persists the user's custom logical panel width for slim or dual mode independently.
    pub fn persist_window_width(&self, is_slim: bool, width: Option<f32>) {
        let normalized = width.filter(|w| w.is_finite()).map(|w| {
            if is_slim {
                AppConfig::clamp_slim_width(w)
            } else {
                AppConfig::clamp_dual_width(w)
            }
        });
        let current = self.config.load();
        let existing = if is_slim {
            current.window.remembered_slim_width
        } else {
            current.window.remembered_dual_width
        };
        let unchanged = match (existing, normalized) {
            (None, None) => true,
            (Some(a), Some(b)) => (a - b).abs() < 0.5,
            _ => false,
        };
        if unchanged {
            return;
        }
        let _ = self.mutate_config_locked(|cfg| {
            if is_slim {
                cfg.window.remembered_slim_width = normalized;
            } else {
                cfg.window.remembered_dual_width = normalized;
            }
        });
        self.save_window_state_and_sync_daemon();
    }
}
