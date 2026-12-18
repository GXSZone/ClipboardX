//! Single production storage opening boundary for `cbx-app`.
//!
//! This module is the **only** file in `cbx-app` permitted to instantiate [`OsSecretStore`],
//! [`BlobStore`], [`HistoryStore`], or [`VaultStore`]. All database handles are transferred
//! immediately into a single-writer background [`CoreEngineActor`], keeping UI views completely
//! isolated from SQLite connections and lock contention.

use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

use cbx_engine::{
    AppPaths, ClipboardService, CoreEngine, CoreEngineActor, EngineWakeup, VaultService,
};
use cbx_model::{AppConfig, ClipboardXError, PlatformCapabilities, SecretStorePolicy};
use cbx_storage::{BlobStore, CryptoKeys, HistoryStore, OsSecretStore, VaultStore};

use crate::logging::redact_home_paths;

const STORAGE_INIT_WATCHDOG_TIMEOUT: Duration = Duration::from_secs(8);

/// Thread-safe handle for persisting and loading encrypted WebDAV and E2EE sync credentials
/// without exposing the underlying secret store constructor outside this storage boundary module.
#[derive(Clone, Debug)]
pub struct SyncCredentialsStore(pub(crate) Arc<OsSecretStore>);

impl SyncCredentialsStore {
    /// Returns the number of live strong references sharing the underlying secret store handle.
    pub(crate) fn ref_count(&self) -> usize {
        Arc::strong_count(&self.0)
    }
}

/// Scoped watchdog that logs a home-path-redacted `WARN` diagnostic if storage or keyring
/// initialization stalls longer than `timeout`, and exits immediately with zero resident thread
/// overhead as soon as initialization completes.
struct StorageInitWatchdog {
    done_tx: Option<SyncSender<()>>,
}

impl StorageInitWatchdog {
    fn spawn(
        timeout: Duration,
        redacted_data_dir: String,
        secret_policy: SecretStorePolicy,
        on_timeout: impl FnOnce(&str, SecretStorePolicy, u64) + Send + 'static,
    ) -> Self {
        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        let _ = thread::Builder::new()
            .name("clipboardx-storage-init-watchdog".to_owned())
            .spawn(move || {
                if matches!(
                    done_rx.recv_timeout(timeout),
                    Err(RecvTimeoutError::Timeout)
                ) {
                    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
                    on_timeout(&redacted_data_dir, secret_policy, timeout_ms);
                }
            });
        Self {
            done_tx: Some(done_tx),
        }
    }
}

impl Drop for StorageInitWatchdog {
    fn drop(&mut self) {
        drop(self.done_tx.take());
    }
}

/// Opens storage repositories under the sole storage boundary and spawns a [`CoreEngineActor`].
///
/// Pass `Some(cap)` for interactive UI hydration (up to `cap` hot-index entries before first paint)
/// or `None` for zero-RAM thin-daemon headless mode.
pub(crate) fn spawn_isolated_engine_actor_with_cap(
    paths: &AppPaths,
    config: AppConfig,
    caps: &PlatformCapabilities,
    isolated_local_secret: bool,
    initial_hot_soft_cap: Option<usize>,
    wakeup: Option<EngineWakeup>,
    before_opening_data: impl FnOnce() -> Result<(), ClipboardXError>,
) -> Result<(CoreEngineActor, SyncCredentialsStore), ClipboardXError> {
    let redacted_dir = redact_home_paths(&paths.data_dir.display().to_string());
    let _watchdog = StorageInitWatchdog::spawn(
        STORAGE_INIT_WATCHDOG_TIMEOUT,
        redacted_dir,
        caps.secret_store_policy,
        |dir, policy, timeout_ms| {
            tracing::warn!(
                data_dir = dir,
                secret_store_policy = ?policy,
                elapsed_ms = timeout_ms,
                "storage initialization exceeded watchdog threshold; OS keyring or filesystem lock may be blocking"
            );
        },
    );

    let secret_store = Arc::new(if isolated_local_secret {
        OsSecretStore::local_file_only(paths.data_dir.as_path())
    } else {
        OsSecretStore::with_policy(caps.secret_store_policy, paths.data_dir.as_path())
    });

    before_opening_data()?;

    let blobs = Arc::new(BlobStore::new(paths.blobs_dir.clone())?);
    let legacy_secret_ref = Arc::clone(&secret_store);
    let (history_store, migrated_legacy) =
        HistoryStore::open_with_legacy_migration(&paths.history_db_path, blobs, move || {
            let master_key = legacy_secret_ref.load_existing_legacy_master_key()?;
            CryptoKeys::derive_from_master(&master_key)
        })?;
    if migrated_legacy {
        tracing::info!("completed one-time shadow decryption migration for history.db");
    }
    let service = ClipboardService::new(history_store);

    let sync_credentials = SyncCredentialsStore(Arc::clone(&secret_store));
    let vault_store = VaultStore::new(paths.vault_db_path.clone());
    let vault = VaultService::new(vault_store, secret_store);

    let engine = match initial_hot_soft_cap {
        Some(soft_cap) => {
            if !isolated_local_secret
                && caps.secret_store_state().is_supported()
                && vault.exists()
                && let Err(err) = vault.try_unlock_trusted(config.local.vault_unlock_policy)
            {
                tracing::warn!(error = %err, "trusted vault unlock skipped during bootstrap");
            }
            CoreEngine::with_options(service, vault, config, soft_cap, wakeup)?
        }
        None => CoreEngine::daemon_headless(service, vault, config, wakeup)?,
    };
    let actor = CoreEngineActor::spawn(engine)?;
    Ok((actor, sync_credentials))
}

/// Executes a single headless automatic E2EE WebDAV synchronization cycle without initializing
/// GPUI or loading the encrypted credential vault, keeping resident thin daemons TLS-free.
///
/// Reuses persisted `<data_dir>/webdav_sync_cache.json` and sealed Argon2id-derived keys from
/// [`OsSecretStore`] under the exclusive `<data_dir>/webdav_sync.lock` RAII guard.
#[cfg(feature = "gui")]
pub fn run_webdav_sync_once_headless(
    paths: &AppPaths,
    config: &AppConfig,
    caps: &PlatformCapabilities,
    trigger: cbx_sync::WebDavSyncTrigger,
    direction: cbx_sync::SyncDirection,
) -> Result<Option<cbx_sync::SyncRunReport>, cbx_sync::SyncError> {
    let endpoint = config.local.webdav_endpoint_url.trim();
    if !config.local.webdav_sync_enabled || endpoint.is_empty() {
        return Ok(None);
    }

    let Some(_process_lock) = cbx_sync::WebDavSyncProcessLock::try_acquire(&paths.data_dir)? else {
        return Ok(None);
    };

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let secret_store =
        OsSecretStore::with_policy(caps.secret_store_policy, paths.data_dir.as_path());
    let Some((webdav_password, e2ee_passphrase, cached_key)) = secret_store
        .load_sync_credentials_with_cache()
        .map_err(cbx_sync::SyncError::Storage)?
    else {
        return Ok(None);
    };
    if e2ee_passphrase.is_empty() {
        return Ok(None);
    }

    let blobs =
        Arc::new(BlobStore::new(paths.blobs_dir.clone()).map_err(cbx_sync::SyncError::Storage)?);
    let history_store =
        HistoryStore::open(&paths.history_db_path, blobs).map_err(cbx_sync::SyncError::Storage)?;
    let remote_dir = if config.local.webdav_remote_dir.trim().is_empty() {
        "ClipboardX-Sync"
    } else {
        config.local.webdav_remote_dir.trim()
    };
    let transport = cbx_sync::WebDavTransport::new(
        endpoint,
        config.local.webdav_username.trim(),
        webdav_password,
        remote_dir,
    )?;

    let scope_hash = cbx_sync::compute_sync_scope_hash(endpoint, remote_dir);
    let persisted_cache = cbx_sync::load_persisted_sync_cache(&paths.data_dir, &scope_hash);
    let mut runtime_cache = cbx_sync::SyncRuntimeCache::from_persisted(
        persisted_cache,
        &scope_hash,
        cached_key.as_ref(),
    );

    let device_name = config.local.sync_device_name.trim();
    let result = cbx_sync::E2eeSyncCoordinator::sync_once_cached(
        &history_store,
        &transport,
        &e2ee_passphrase,
        now_ms,
        (!device_name.is_empty()).then_some(device_name),
        direction,
        &mut runtime_cache,
    );
    let _ = cbx_sync::save_persisted_sync_cache(&paths.data_dir, &runtime_cache.persisted);
    if runtime_cache.derived_key_updated
        && let Some(new_key) = runtime_cache.export_derived_key()
    {
        let _ = secret_store.update_cached_sync_derived_key(Some(&new_key));
    }

    match result {
        Ok(report) => {
            let record = cbx_sync::WebDavSyncStatusRecord::from_success(now_ms, trigger, report);
            let _ = cbx_sync::save_webdav_sync_status(&paths.data_dir, &record);
            Ok(Some(report))
        }
        Err(err) => {
            let retry_after = match &err {
                cbx_sync::SyncError::RateLimited {
                    retry_after_secs, ..
                } => Some(*retry_after_secs),
                _ => None,
            };
            let prev = cbx_sync::load_webdav_sync_status(&paths.data_dir);
            let record = cbx_sync::WebDavSyncStatusRecord::from_failure_with_rate_limit(
                prev.as_ref(),
                now_ms,
                trigger,
                &err.to_string(),
                retry_after,
            );
            let _ = cbx_sync::save_webdav_sync_status(&paths.data_dir, &record);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn watchdog_stays_silent_when_dropped_early_and_fires_when_stalled() {
        let fired_fast = Arc::new(AtomicBool::new(false));
        let fast_flag = Arc::clone(&fired_fast);
        let guard = StorageInitWatchdog::spawn(
            Duration::from_millis(80),
            "<HOME>/ClipboardX".to_owned(),
            SecretStorePolicy::OsKeyring,
            move |_, _, _| {
                fast_flag.store(true, Ordering::Release);
            },
        );
        drop(guard);
        thread::sleep(Duration::from_millis(110));
        assert!(!fired_fast.load(Ordering::Acquire));

        let (alert_tx, alert_rx) = mpsc::sync_channel::<String>(1);
        let _slow_guard = StorageInitWatchdog::spawn(
            Duration::from_millis(20),
            "<HOME>/ClipboardX".to_owned(),
            SecretStorePolicy::OsKeyring,
            move |dir, _, _| {
                let _ = alert_tx.send(dir.to_owned());
            },
        );
        let alerted_dir = alert_rx.recv_timeout(Duration::from_secs(2)).ok();
        assert_eq!(alerted_dir.as_deref(), Some("<HOME>/ClipboardX"));
    }
}
