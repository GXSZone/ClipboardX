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
use cbx_model::{AppConfig, ClipboardXError, PlatformCapabilities, SecretStore};
use cbx_storage_blob::{BlobStore, CryptoKeys};
use cbx_storage_sqlite::{HistoryStore, OsSecretStore, VaultStore};

/// Opens encrypted CAS blobs, `history.db`, and `vault.db`, then spawns the dedicated
/// single-writer [`CoreEngineActor`] thread without exposing raw store handles to the UI layer.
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
    let master_key = secret_store.get_or_create_master_key()?;
    let keys = CryptoKeys::derive_from_master(&master_key)?;

    before_opening_data()?;

    let blobs = Arc::new(BlobStore::new(paths.blobs_dir.clone(), keys.blob_key)?);
    let history_store = HistoryStore::open(&paths.history_db_path, &keys.db_key_hex, blobs)?;
    let service = ClipboardService::new(history_store);

    let vault_store = VaultStore::new(paths.vault_db_path.clone());
    let vault = VaultService::new(vault_store, secret_store);
    if !isolated_local_secret
        && caps.supports_trusted_vault_keyring()
        && let Err(err) = vault.try_unlock_trusted(config.vault_unlock_policy)
    {
        tracing::warn!(error = %err, "trusted vault unlock skipped during bootstrap");
    }

    let engine =
        CoreEngine::with_options(service, vault, config, DEFAULT_HOT_INDEX_SOFT_CAP, wakeup)?;
    CoreEngineActor::spawn(engine)
}
