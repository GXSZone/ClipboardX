//! Single production storage opening boundary for `cbx-app`.
//!
//! This module is the **only** file in `cbx-app` permitted to instantiate [`OsSecretStore`],
//! [`BlobStore`], [`HistoryStore`], or [`VaultStore`]. All database handles are transferred
//! immediately into a single-writer background [`CoreEngineActor`], keeping UI views completely
//! isolated from SQLite connections and lock contention.

use std::sync::Arc;

use cbx_engine::{
    AppPaths, ClipboardService, CoreEngine, CoreEngineActor, DEFAULT_HOT_INDEX_SOFT_CAP,
    EngineWakeup, VaultService,
};
use cbx_model::{AppConfig, CapabilityState, ClipboardXError, PlatformCapabilities};
use cbx_storage::{BlobStore, CryptoKeys, HistoryStore, OsSecretStore, VaultStore};

/// Opens keyless CAS blobs, standard plaintext `history.db` (performing one-time automatic shadow
/// decryption only when a legacy `v0.7.x` encrypted header is detected), and mandatory-encrypted
/// `vault.db`, then spawns the dedicated single-writer [`CoreEngineActor`] thread.
pub(super) fn spawn_isolated_engine_actor(
    paths: &AppPaths,
    config: AppConfig,
    caps: &PlatformCapabilities,
    isolated_local_secret: bool,
    wakeup: Option<EngineWakeup>,
    before_opening_data: impl FnOnce() -> Result<(), ClipboardXError>,
) -> Result<CoreEngineActor, ClipboardXError> {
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

    let vault_store = VaultStore::new(paths.vault_db_path.clone());
    let vault = VaultService::new(vault_store, secret_store);
    if !isolated_local_secret
        && caps.secret_store_state() == CapabilityState::Supported
        && vault.exists()
        && let Err(err) = vault.try_unlock_trusted(config.vault_unlock_policy)
    {
        tracing::warn!(error = %err, "trusted vault unlock skipped during bootstrap");
    }

    let engine =
        CoreEngine::with_options(service, vault, config, DEFAULT_HOT_INDEX_SOFT_CAP, wakeup)?;
    CoreEngineActor::spawn(engine)
}
