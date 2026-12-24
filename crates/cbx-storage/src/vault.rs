//! Encrypted isolated credential repository (`vault.db`) sealed with `Argon2id` +
//! `XChaCha20-Poly1305` envelope encryption, trusted keyring DEK caching, password-free list
//! projections (`VaultRowMeta`), and on-demand zeroizing secret queries (`VaultSecretDetail`).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cbx_domain::{
    SecretStore, StorageError, VaultCategory, VaultEntry, VaultEntryDraft, VaultEntryId,
    VaultRowMeta, VaultSecretDetail, VaultUnlockPolicy, has_valid_totp_secret,
};
use rand::Rng;
use rusqlite::{Connection, OptionalExtension, Row, params};
use zeroize::Zeroizing;

use crate::history_queries::{collect_mapped_rows, escape_like_token, has_non_ascii_cased_char};
use crate::migrations::migrate_vault_db;
use crate::vault_envelope::{
    DEK_LEN, unwrap_passphrase_envelope, validate_passphrase, write_passphrase_envelope,
};

const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;
const DEFAULT_VAULT_TIMEOUT_MINUTES: u32 = 15;
const VAULT_META_SELECT_COLUMNS: &str = "id, title, username, login_url, category, totp_secret, note, auto_submit, pinyin_index, updated_at";

fn decode_trusted_dek(bytes: &[u8]) -> Result<Zeroizing<[u8; DEK_LEN]>, StorageError> {
    if bytes.len() != DEK_LEN {
        return Err(StorageError::keyring(
            "stored trusted vault DEK has unexpected length".to_owned(),
        ));
    }
    let mut arr = Zeroizing::new([0u8; DEK_LEN]);
    arr.copy_from_slice(bytes);
    Ok(arr)
}

/// Encapsulates the vault session mutex and lock policy so no method on [`VaultStore`]
/// can borrow an unlocked database connection or DEK without passing timeout validation.
mod session_gate {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use cbx_domain::{StorageError, VaultUnlockPolicy};
    use rusqlite::Connection;
    use zeroize::Zeroizing;

    use crate::vault_envelope::DEK_LEN;

    use super::DEFAULT_VAULT_TIMEOUT_MINUTES;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) struct VaultLockConfig {
        pub(super) policy: VaultUnlockPolicy,
        pub(super) timeout_minutes: u32,
    }

    impl Default for VaultLockConfig {
        fn default() -> Self {
            Self {
                policy: VaultUnlockPolicy::PromptWithTimeout,
                timeout_minutes: DEFAULT_VAULT_TIMEOUT_MINUTES,
            }
        }
    }

    impl VaultLockConfig {
        pub(super) const fn new(policy: VaultUnlockPolicy, timeout_minutes: u32) -> Self {
            Self {
                policy,
                timeout_minutes,
            }
        }

        pub(super) const fn idle_timeout(self) -> Duration {
            let clamped_minutes = if self.timeout_minutes == 0 {
                1
            } else {
                self.timeout_minutes
            };
            Duration::from_secs(clamped_minutes as u64 * 60)
        }

        pub(super) const fn is_elapsed_expired(self, idle_elapsed: Duration) -> bool {
            matches!(self.policy, VaultUnlockPolicy::PromptWithTimeout)
                && idle_elapsed.as_secs() >= self.idle_timeout().as_secs()
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum SessionAccessMode {
        /// Explicit user-driven vault action: refreshes idle timeout only if not expired.
        ActiveUserAction,
        /// Background/passive query (snapshot sync, TOTP tick, status): checks timeout without renewing.
        PassiveRead,
    }

    pub(super) struct VaultSession {
        pub(super) conn: Connection,
        pub(super) dek: Zeroizing<[u8; DEK_LEN]>,
        pub(super) last_active_at: Instant,
        /// Elapsed idle time already accumulated before restoring a handoff DEK across processes.
        pub(super) prior_idle_elapsed: Duration,
    }

    pub(super) type VaultHook = Arc<dyn Fn() + Send + Sync>;

    struct GateState {
        config: VaultLockConfig,
        session: Option<VaultSession>,
        on_active_activity: Option<VaultHook>,
        on_timeout_expired: Option<VaultHook>,
    }

    pub(super) struct VaultSessionGate {
        inner: Mutex<GateState>,
    }

    impl VaultSessionGate {
        pub(super) fn new(config: VaultLockConfig) -> Self {
            Self {
                inner: Mutex::new(GateState {
                    config,
                    session: None,
                    on_active_activity: None,
                    on_timeout_expired: None,
                }),
            }
        }

        pub(super) fn set_lifecycle_hooks(
            &self,
            on_active_activity: VaultHook,
            on_timeout_expired: VaultHook,
        ) {
            if let Ok(mut state) = self.inner.lock() {
                state.on_active_activity = Some(on_active_activity);
                state.on_timeout_expired = Some(on_timeout_expired);
            }
        }

        fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, GateState>, StorageError> {
            self.inner
                .lock()
                .map_err(|_| StorageError::database("vault mutex poisoned".to_owned()))
        }

        fn total_idle_elapsed(sess: &VaultSession, now: Instant) -> Duration {
            now.saturating_duration_since(sess.last_active_at)
                .saturating_add(sess.prior_idle_elapsed)
        }

        fn is_expired_at(config: VaultLockConfig, sess: &VaultSession, now: Instant) -> bool {
            config.is_elapsed_expired(Self::total_idle_elapsed(sess, now))
        }

        fn expire_in_place(state: &mut GateState, now: Instant) -> (bool, Option<VaultHook>) {
            let expired = state
                .session
                .as_ref()
                .is_some_and(|sess| Self::is_expired_at(state.config, sess, now));
            if expired {
                state.session = None;
                return (true, state.on_timeout_expired.clone());
            }
            (false, None)
        }

        pub(super) fn set_lock_config(&self, config: VaultLockConfig) -> bool {
            let (expired, hook) = {
                let Ok(mut state) = self.inner.lock() else {
                    return false;
                };
                state.config = config;
                Self::expire_in_place(&mut state, Instant::now())
            };
            if let Some(cb) = hook {
                cb();
            }
            expired
        }

        pub(super) fn expire_if_timed_out(&self) -> bool {
            let (expired, hook) = {
                let Ok(mut state) = self.inner.lock() else {
                    return false;
                };
                Self::expire_in_place(&mut state, Instant::now())
            };
            if let Some(cb) = hook {
                cb();
            }
            expired
        }

        pub(super) fn is_unlocked(&self) -> bool {
            let (unlocked, hook) = {
                let Ok(mut state) = self.inner.lock() else {
                    return false;
                };
                let (_, hook) = Self::expire_in_place(&mut state, Instant::now());
                (state.session.is_some(), hook)
            };
            if let Some(cb) = hook {
                cb();
            }
            unlocked
        }

        pub(super) fn remaining_unlock_seconds(&self) -> Option<u64> {
            let (remaining, hook) = {
                let mut state = self.inner.lock().ok()?;
                let now = Instant::now();
                let (_, hook) = Self::expire_in_place(&mut state, now);
                let rem = if state.config.policy != VaultUnlockPolicy::PromptWithTimeout {
                    None
                } else {
                    state.session.as_ref().and_then(|sess| {
                        let elapsed = Self::total_idle_elapsed(sess, now);
                        state
                            .config
                            .idle_timeout()
                            .checked_sub(elapsed)
                            .map(|d| d.as_secs())
                    })
                };
                (rem, hook)
            };
            if let Some(cb) = hook {
                cb();
            }
            remaining
        }

        pub(super) fn install_session_with_remaining_ttl(
            &self,
            conn: Connection,
            dek: Zeroizing<[u8; DEK_LEN]>,
            remaining_ttl_ms: Option<u64>,
        ) -> Result<(), StorageError> {
            let mut state = self.lock_state()?;
            let now = Instant::now();
            let prior_idle_elapsed = match (state.config.policy, remaining_ttl_ms) {
                (VaultUnlockPolicy::PromptWithTimeout, Some(0)) => {
                    state.session = None;
                    return Err(StorageError::VaultLocked);
                }
                (VaultUnlockPolicy::PromptWithTimeout, Some(rem_ms)) => {
                    let timeout = state.config.idle_timeout();
                    let clamped_rem = Duration::from_millis(rem_ms).min(timeout);
                    timeout.saturating_sub(clamped_rem)
                }
                _ => Duration::ZERO,
            };
            state.session = Some(VaultSession {
                conn,
                dek,
                last_active_at: now,
                prior_idle_elapsed,
            });
            Ok(())
        }

        pub(super) fn lock(&self) {
            if let Ok(mut state) = self.inner.lock() {
                state.session = None;
            }
        }

        pub(super) fn with_session<T>(
            &self,
            mode: SessionAccessMode,
            f: impl FnOnce(&mut VaultSession) -> Result<T, StorageError>,
        ) -> Result<T, StorageError> {
            let (res, hook) = {
                let mut state = self.lock_state()?;
                let now = Instant::now();
                let (expired, exp_hook) = Self::expire_in_place(&mut state, now);
                if expired {
                    (Err(StorageError::VaultLocked), exp_hook)
                } else {
                    let active_hook = if mode == SessionAccessMode::ActiveUserAction {
                        state.on_active_activity.clone()
                    } else {
                        None
                    };
                    let Some(sess) = state.session.as_mut() else {
                        return Err(StorageError::VaultLocked);
                    };
                    if mode == SessionAccessMode::ActiveUserAction {
                        sess.last_active_at = now;
                        sess.prior_idle_elapsed = Duration::ZERO;
                    }
                    (f(sess), active_hook)
                }
            };
            if let Some(cb) = hook {
                cb();
            }
            res
        }

        pub(super) fn with_maintenance_connection(&self, f: impl FnOnce(&Connection)) {
            let hook = {
                let Ok(mut state) = self.inner.lock() else {
                    return;
                };
                let (expired, hook) = Self::expire_in_place(&mut state, Instant::now());
                if !expired && let Some(sess) = state.session.as_ref() {
                    f(&sess.conn);
                }
                hook
            };
            if let Some(cb) = hook {
                cb();
            }
        }

        #[cfg(test)]
        pub(super) fn backdate_last_active_for_test(&self, delta: Duration) -> bool {
            let Ok(mut state) = self.inner.lock() else {
                return false;
            };
            let Some(sess) = state.session.as_mut() else {
                return false;
            };
            sess.prior_idle_elapsed = sess.prior_idle_elapsed.saturating_add(delta);
            true
        }

        #[cfg(test)]
        pub(super) fn idle_clock_for_test(&self) -> Option<(Instant, Duration)> {
            self.inner.lock().ok().and_then(|state| {
                state
                    .session
                    .as_ref()
                    .map(|s| (s.last_active_at, s.prior_idle_elapsed))
            })
        }
    }
}

use session_gate::{SessionAccessMode, VaultLockConfig, VaultSessionGate};

/// Encrypted isolated credential repository (`vault.db`) using envelope encryption
/// (`Argon2id` + `XChaCha20-Poly1305` wrapped 256-bit DEK) and full SQLite3MC ChaCha20 pages.
#[derive(Clone)]
pub struct VaultStore {
    db_path: PathBuf,
    envelope_path: PathBuf,
    gate: Arc<VaultSessionGate>,
}

impl VaultStore {
    /// Creates a store handle referencing `<vault_db_path>` and sidecar `<vault.key.json>`.
    pub fn new(db_path: PathBuf) -> Self {
        let envelope_path = db_path.with_extension("key.json");
        Self {
            db_path,
            envelope_path,
            gate: Arc::new(VaultSessionGate::new(VaultLockConfig::default())),
        }
    }

    pub fn exists(&self) -> bool {
        self.db_path.exists()
    }

    pub fn has_passphrase_envelope(&self) -> bool {
        self.envelope_path.exists()
    }

    /// Synchronizes the active lock policy and idle timeout owned by this vault store.
    ///
    /// Returns `true` when tightening the policy immediately expired and cleared an unlocked session.
    pub fn set_lock_config(&self, policy: VaultUnlockPolicy, timeout_minutes: u32) -> bool {
        self.gate
            .set_lock_config(VaultLockConfig::new(policy, timeout_minutes))
    }

    /// Passively checks whether the active session has exceeded its idle timeout and immediately
    /// zeroes its DEK if expired. Returns `true` when an unlocked session transitioned to locked.
    pub fn expire_if_timed_out(&self) -> bool {
        self.gate.expire_if_timed_out()
    }

    /// Queries the unlocked vault SQLite connection's `PRAGMA temp_store` mode (`2` = `MEMORY`)
    /// without renewing the idle timeout.
    pub fn pragma_temp_store(&self) -> Result<i64, StorageError> {
        self.gate
            .with_session(SessionAccessMode::PassiveRead, |sess| {
                sess.conn
                    .query_row("PRAGMA temp_store;", [], |r| r.get(0))
                    .map_err(|err| {
                        StorageError::database(format!("query vault temp_store failed: {err}"))
                    })
            })
    }

    /// Returns whether an active unlocked session exists and has not expired.
    /// Automatically locks and zeroes the DEK when `PromptWithTimeout` expires without renewing.
    pub fn is_unlocked(&self) -> bool {
        self.gate.is_unlocked()
    }

    /// Returns the remaining seconds until automatic timeout lock when `PromptWithTimeout` is active,
    /// without renewing the idle timeout.
    pub fn remaining_unlock_seconds(&self) -> Option<u64> {
        self.gate.remaining_unlock_seconds()
    }

    /// Drops the active DB connection and zeroes the in-memory DEK immediately.
    pub fn lock(&self) {
        self.gate.lock();
    }

    /// Releases non-essential SQLite page cache memory when an unlocked session is idle,
    /// expiring timed-out sessions first and never renewing the idle timer.
    pub fn shrink_memory(&self) {
        self.gate.with_maintenance_connection(|conn| {
            crate::fault_log::sql(
                conn.execute_batch("PRAGMA shrink_memory;"),
                "vault shrink_memory",
            );
        });
    }

    /// Flushes committed WAL frames back to `vault.db` when an unlocked session is active
    /// without blocking readers, expiring timed-out sessions first and never renewing the idle timer.
    pub fn checkpoint_wal_passive(&self) {
        self.gate.with_maintenance_connection(|conn| {
            crate::fault_log::sql(
                conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);"),
                "vault wal_checkpoint(PASSIVE)",
            );
        });
    }

    /// Unlocks an already-initialized `vault.db` silently using the OS keyring trusted DEK cache.
    ///
    /// Never initializes a bare passphrase-free `vault.db`: brand-new vaults must always be
    /// created with a master passphrase via [`Self::init_with_passphrase`] before optionally
    /// caching a trusted DEK copy in the OS keyring.
    pub fn unlock_trusted(&self, secret_store: &dyn SecretStore) -> Result<(), StorageError> {
        if !self.db_path.exists() {
            return Err(StorageError::VaultLocked);
        }
        let raw_dek = secret_store
            .load_vault_trusted_dek()?
            .ok_or(StorageError::VaultLocked)?;
        let dek = decode_trusted_dek(&raw_dek)?;
        self.open_with_dek(dek)
    }

    /// Creates a new encrypted `vault.db` sealed by an Argon2id passphrase envelope
    /// (and optionally caches a trusted DEK copy in `secret_store`).
    pub fn init_with_passphrase(
        &self,
        passphrase: &[u8],
        trusted_secret_store: Option<&dyn SecretStore>,
    ) -> Result<(), StorageError> {
        validate_passphrase(passphrase)?;
        if self.envelope_path.exists() {
            return Err(StorageError::database(
                "vault passphrase envelope already exists".to_owned(),
            ));
        }
        if self.db_path.exists() {
            return Err(StorageError::vault_key_mismatch(
                "verify vault.db key failed: existing vault.db requires its original key"
                    .to_owned(),
            ));
        }

        let mut dek = Zeroizing::new([0u8; DEK_LEN]);
        rand::rng().fill_bytes(&mut *dek);

        let dek_copy = Zeroizing::new(*dek);
        if let Err(err) = self.open_with_dek(dek) {
            // First-time initialization failed midway (disk full, migration failure, ...):
            // remove any vault.db/WAL/SHM created by this call so a retry is not rejected as
            // "existing vault.db requires its original key".
            self.lock();
            for path in [
                &self.db_path,
                &PathBuf::from(format!("{}-wal", self.db_path.display())),
                &PathBuf::from(format!("{}-shm", self.db_path.display())),
                &self.envelope_path,
            ] {
                if path.exists() {
                    crate::fault_log::remove_file(path, "vault init rollback cleanup");
                }
            }
            return Err(err);
        }
        if let Err(err) = write_passphrase_envelope(&self.envelope_path, passphrase, &dek_copy) {
            self.lock();
            let wal_path = PathBuf::from(format!("{}-wal", self.db_path.display()));
            let shm_path = PathBuf::from(format!("{}-shm", self.db_path.display()));
            for path in [&self.db_path, &wal_path, &shm_path, &self.envelope_path] {
                if path.exists() {
                    crate::fault_log::remove_file(path, "vault init rollback cleanup");
                }
            }
            return Err(err);
        }
        if let Some(store) = trusted_secret_store
            && let Err(err) = store.save_vault_trusted_dek(&*dek_copy)
        {
            tracing::warn!(error = %err, "cache trusted vault DEK after passphrase init failed");
        }

        Ok(())
    }

    /// Upgrades an existing trusted-keyring-only `vault.db` (without `vault.key.json`)
    /// by verifying the cached keyring DEK against `vault.db` first, then sealing that exact
    /// DEK inside a new passphrase envelope without ever clobbering the keyring or DB key.
    pub fn attach_passphrase_via_trusted(
        &self,
        passphrase: &[u8],
        secret_store: &dyn SecretStore,
        keep_trusted_cache: bool,
    ) -> Result<(), StorageError> {
        validate_passphrase(passphrase)?;
        if self.envelope_path.exists() {
            return Err(StorageError::database(
                "vault passphrase envelope already exists".to_owned(),
            ));
        }

        let raw_dek = secret_store.load_vault_trusted_dek()?.ok_or_else(|| {
            StorageError::vault_key_mismatch(
                "verify vault.db key failed: trusted keyring DEK missing for existing vault.db"
                    .to_owned(),
            )
        })?;
        let dek = decode_trusted_dek(&raw_dek)?;
        let dek_copy = Zeroizing::new(*dek);

        self.open_with_dek(dek)?;
        if let Err(err) = write_passphrase_envelope(&self.envelope_path, passphrase, &dek_copy) {
            self.lock();
            return Err(err);
        }
        if !keep_trusted_cache {
            // The passphrase envelope is already committed; surface keyring removal failures so
            // the caller can warn that the trusted passwordless cache may still be active rather
            // than silently reporting that it was cleared.
            secret_store.clear_vault_trusted_dek()?;
        }
        Ok(())
    }

    /// Permanently removes a mismatched or corrupted `vault.db`, its WAL/SHM sidecars,
    /// `vault.key.json`, and cached trusted DEK so the user can cleanly re-initialize.
    pub fn reset_vault(&self, secret_store: &dyn SecretStore) -> Result<(), StorageError> {
        self.lock();
        let wal_path = PathBuf::from(format!("{}-wal", self.db_path.display()));
        let shm_path = PathBuf::from(format!("{}-shm", self.db_path.display()));
        for path in [&self.db_path, &wal_path, &shm_path, &self.envelope_path] {
            if path.exists() {
                fs::remove_file(path).map_err(|err| {
                    StorageError::blob_io(format!("remove vault artifact failed: {err}"))
                })?;
            }
        }
        secret_store.clear_vault_trusted_dek()?;
        Ok(())
    }

    /// Unlocks `vault.db` using the user's master passphrase envelope.
    pub fn unlock_with_passphrase(&self, passphrase: &[u8]) -> Result<(), StorageError> {
        let dek = unwrap_passphrase_envelope(&self.envelope_path, passphrase)?;
        self.open_with_dek(dek)
    }

    /// Exports a zeroizing copy of the active in-memory DEK without renewing idle timeout,
    /// returning `None` if the vault is locked or has already timed out.
    pub fn export_unlocked_dek(&self) -> Option<Zeroizing<[u8; DEK_LEN]>> {
        self.gate
            .with_session(SessionAccessMode::PassiveRead, |sess| {
                Ok(Zeroizing::new(*sess.dek))
            })
            .ok()
    }

    /// Registers lifecycle callbacks fired outside the internal mutex on explicit user vault
    /// activity (idle renewal) and passive timeout expiration so cross-process caches stay synced.
    pub fn set_session_lifecycle_hooks(
        &self,
        on_active_activity: Arc<dyn Fn() + Send + Sync>,
        on_timeout_expired: Arc<dyn Fn() + Send + Sync>,
    ) {
        self.gate
            .set_lifecycle_hooks(on_active_activity, on_timeout_expired);
    }

    /// Restores an unlocked session directly from an in-memory DEK handed over across daemon/UI
    /// IPC, preserving `remaining_ttl_ms` so passive UI launches never extend the idle timeout.
    pub fn restore_unlocked_session_with_dek(
        &self,
        dek: Zeroizing<[u8; DEK_LEN]>,
        remaining_ttl_ms: Option<u64>,
    ) -> Result<(), StorageError> {
        self.open_with_dek_and_remaining_ttl(dek, remaining_ttl_ms)
    }

    /// Attaches a passphrase envelope to a vault previously initialized only via trusted keyring,
    /// using the currently unlocked in-memory DEK after verifying the session has not timed out.
    pub fn attach_passphrase_while_unlocked(
        &self,
        new_passphrase: &[u8],
    ) -> Result<(), StorageError> {
        validate_passphrase(new_passphrase)?;
        let dek = self
            .gate
            .with_session(SessionAccessMode::ActiveUserAction, |sess| {
                Ok(Zeroizing::new(*sess.dek))
            })?;
        write_passphrase_envelope(&self.envelope_path, new_passphrase, &dek)
    }

    /// Rotates the envelope passphrase without re-encrypting the underlying database pages.
    pub fn change_passphrase(
        &self,
        current_passphrase: &[u8],
        new_passphrase: &[u8],
    ) -> Result<(), StorageError> {
        validate_passphrase(new_passphrase)?;
        let dek = unwrap_passphrase_envelope(&self.envelope_path, current_passphrase)?;
        write_passphrase_envelope(&self.envelope_path, new_passphrase, &dek)
    }

    /// Caches the currently unlocked DEK into OS keyring for trusted passwordless unlocks
    /// after verifying the active session has not timed out.
    pub fn enable_trusted_cache(&self, secret_store: &dyn SecretStore) -> Result<(), StorageError> {
        let dek = self
            .gate
            .with_session(SessionAccessMode::ActiveUserAction, |sess| {
                Ok(Zeroizing::new(*sess.dek))
            })?;
        secret_store.save_vault_trusted_dek(&*dek)
    }

    /// Inserts a new credential entry into the unlocked vault.
    pub fn create_entry(
        &self,
        draft: &VaultEntryDraft,
        pinyin_index: &str,
        now_ms: i64,
    ) -> Result<VaultEntryId, StorageError> {
        let title = draft.title.trim();
        if title.is_empty() || draft.username.trim().is_empty() {
            return Err(StorageError::database(
                "vault entry requires non-empty title and username".to_owned(),
            ));
        }

        self.gate
            .with_session(SessionAccessMode::ActiveUserAction, |sess| {
                sess.conn
                    .execute(
                        "INSERT INTO vault_entries (
                            title, username, password, login_url, category, totp_secret,
                            note, auto_submit, pinyin_index, updated_at
                         )
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        params![
                            title,
                            draft.username.trim(),
                            draft.password,
                            draft.login_url.trim(),
                            draft.category.as_str(),
                            draft.totp_secret.trim(),
                            draft.note.trim(),
                            i64::from(draft.auto_submit),
                            pinyin_index,
                            now_ms,
                        ],
                    )
                    .map_err(|err| {
                        StorageError::database(format!("insert vault entry failed: {err}"))
                    })?;

                Ok(VaultEntryId(sess.conn.last_insert_rowid()))
            })
    }

    /// Updates an existing credential entry.
    pub fn update_entry(
        &self,
        id: VaultEntryId,
        draft: &VaultEntryDraft,
        pinyin_index: &str,
        now_ms: i64,
    ) -> Result<(), StorageError> {
        let title = draft.title.trim();
        if title.is_empty() || draft.username.trim().is_empty() {
            return Err(StorageError::database(
                "vault entry requires non-empty title and username".to_owned(),
            ));
        }

        self.gate
            .with_session(SessionAccessMode::ActiveUserAction, |sess| {
                let affected = sess
                    .conn
                    .execute(
                        "UPDATE vault_entries
                         SET title = ?1, username = ?2, password = ?3, login_url = ?4,
                             category = ?5, totp_secret = ?6, note = ?7,
                             auto_submit = ?8, pinyin_index = ?9, updated_at = ?10
                         WHERE id = ?11",
                        params![
                            title,
                            draft.username.trim(),
                            draft.password,
                            draft.login_url.trim(),
                            draft.category.as_str(),
                            draft.totp_secret.trim(),
                            draft.note.trim(),
                            i64::from(draft.auto_submit),
                            pinyin_index,
                            now_ms,
                            id.0,
                        ],
                    )
                    .map_err(|err| {
                        StorageError::database(format!("update vault entry failed: {err}"))
                    })?;

                if affected == 0 {
                    return Err(StorageError::not_found(id.to_string()));
                }
                Ok(())
            })
    }

    /// Toggles per-entry `auto_submit` flag directly.
    pub fn toggle_auto_submit(&self, id: VaultEntryId, now_ms: i64) -> Result<bool, StorageError> {
        self.gate
            .with_session(SessionAccessMode::ActiveUserAction, |sess| {
                let affected = sess
                    .conn
                    .execute(
                        "UPDATE vault_entries
                         SET auto_submit = CASE WHEN auto_submit = 0 THEN 1 ELSE 0 END,
                             updated_at = ?1
                         WHERE id = ?2",
                        params![now_ms, id.0],
                    )
                    .map_err(|err| {
                        StorageError::database(format!("toggle auto_submit failed: {err}"))
                    })?;
                if affected == 0 {
                    return Err(StorageError::not_found(id.to_string()));
                }

                let val: i64 = sess
                    .conn
                    .query_row(
                        "SELECT auto_submit FROM vault_entries WHERE id = ?1",
                        params![id.0],
                        |r| r.get(0),
                    )
                    .map_err(|err| {
                        StorageError::database(format!("read auto_submit failed: {err}"))
                    })?;
                Ok(val != 0)
            })
    }

    /// Deletes a credential entry permanently.
    pub fn delete_entry(&self, id: VaultEntryId) -> Result<(), StorageError> {
        self.gate
            .with_session(SessionAccessMode::ActiveUserAction, |sess| {
                let affected = sess
                    .conn
                    .execute("DELETE FROM vault_entries WHERE id = ?1", params![id.0])
                    .map_err(|err| {
                        StorageError::database(format!("delete vault entry failed: {err}"))
                    })?;
                if affected == 0 {
                    return Err(StorageError::not_found(id.to_string()));
                }
                Ok(())
            })
    }

    /// Lists password-free and TOTP-secret-free vault row metadata inside the unlocked vault
    /// without selecting the `password` column.
    ///
    /// Enforces session timeout passively without extending idle expiration so background
    /// snapshot refreshes triggered by normal clipboard events never keep the vault unlocked.
    pub fn list_row_metas(&self, query: &str) -> Result<Vec<VaultRowMeta>, StorageError> {
        self.gate
            .with_session(SessionAccessMode::PassiveRead, |sess| {
                let trimmed = query.trim();
                let base_sql = format!(
                    "SELECT {VAULT_META_SELECT_COLUMNS}
                     FROM vault_entries
                     ORDER BY updated_at DESC"
                );
                if trimmed.is_empty() {
                    return collect_mapped_rows(
                        &sess.conn,
                        &base_sql,
                        [],
                        "list_row_metas",
                        0,
                        map_vault_row_meta,
                    );
                }
                if has_non_ascii_cased_char(trimmed) {
                    let needle_lower = trimmed.to_lowercase();
                    let all = collect_mapped_rows(
                        &sess.conn,
                        &base_sql,
                        [],
                        "search row_metas",
                        0,
                        map_vault_row_meta,
                    )?;
                    return Ok(all
                        .into_iter()
                        .filter(|meta| {
                            meta.title.to_lowercase().contains(&needle_lower)
                                || meta.username.to_lowercase().contains(&needle_lower)
                                || meta.login_url.to_lowercase().contains(&needle_lower)
                                || meta.note.to_lowercase().contains(&needle_lower)
                                || meta.pinyin_index.to_lowercase().contains(&needle_lower)
                        })
                        .collect());
                }
                let escaped = escape_like_token(trimmed);
                let pattern = format!("%{escaped}%");
                let sql = format!(
                    "SELECT {VAULT_META_SELECT_COLUMNS}
                     FROM vault_entries
                     WHERE title LIKE ?1 ESCAPE '\\'
                        OR username LIKE ?1 ESCAPE '\\'
                        OR login_url LIKE ?1 ESCAPE '\\'
                        OR note LIKE ?1 ESCAPE '\\'
                        OR pinyin_index LIKE ?1 ESCAPE '\\'
                     ORDER BY updated_at DESC"
                );
                collect_mapped_rows(
                    &sess.conn,
                    &sql,
                    params![pattern],
                    "search row_metas",
                    0,
                    map_vault_row_meta,
                )
            })
    }

    fn query_secret_detail_with_mode(
        &self,
        id: VaultEntryId,
        mode: SessionAccessMode,
    ) -> Result<VaultSecretDetail, StorageError> {
        self.gate.with_session(mode, |sess| {
            let detail = sess
                .conn
                .query_row(
                    "SELECT id, title, username, password, login_url, category, totp_secret, note, auto_submit
                     FROM vault_entries
                     WHERE id = ?1",
                    params![id.0],
                    map_vault_secret_detail,
                )
                .optional()
                .map_err(|err| {
                    StorageError::database(format!("get_secret_detail failed: {err}"))
                })?;

            detail.ok_or_else(|| StorageError::not_found(id.to_string()))
        })
    }

    /// Fetches a single decrypted credential detail with zeroizing drop protection on demand for
    /// an explicit user-triggered action (reveal, copy, edit, autofill), enforcing timeout and
    /// renewing the idle timer only while active.
    pub fn get_secret_detail(&self, id: VaultEntryId) -> Result<VaultSecretDetail, StorageError> {
        self.query_secret_detail_with_mode(id, SessionAccessMode::ActiveUserAction)
    }

    /// Fetches a single decrypted credential detail passively for UI TOTP countdown rendering,
    /// enforcing session timeout strictly without extending the idle timer.
    pub fn get_secret_detail_passive(
        &self,
        id: VaultEntryId,
    ) -> Result<VaultSecretDetail, StorageError> {
        self.query_secret_detail_with_mode(id, SessionAccessMode::PassiveRead)
    }

    /// Exports every entry inside the unlocked vault without any row limit, enforcing session
    /// timeout before reading any decrypted credential row.
    pub fn export_all_entries(&self) -> Result<Vec<VaultEntry>, StorageError> {
        self.gate
            .with_session(SessionAccessMode::ActiveUserAction, |sess| {
                collect_mapped_rows(
                    &sess.conn,
                    "SELECT id, title, username, password, login_url, category, totp_secret,
                            note, auto_submit, pinyin_index, updated_at
                     FROM vault_entries
                     ORDER BY updated_at DESC, id ASC",
                    [],
                    "export_all_entries",
                    0,
                    map_vault_row,
                )
            })
    }

    fn open_with_dek(&self, dek: Zeroizing<[u8; DEK_LEN]>) -> Result<(), StorageError> {
        self.open_with_dek_and_remaining_ttl(dek, None)
    }

    fn open_with_dek_and_remaining_ttl(
        &self,
        dek: Zeroizing<[u8; DEK_LEN]>,
        remaining_ttl_ms: Option<u64>,
    ) -> Result<(), StorageError> {
        if let Some(parent) = self.db_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| StorageError::database(format!("create vault dir failed: {err}")))?;
        }

        let conn = Connection::open(&self.db_path)
            .map_err(|err| StorageError::database(format!("open vault.db failed: {err}")))?;
        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(|err| {
                StorageError::database(format!("set vault.db busy_timeout failed: {err}"))
            })?;
        let dek_hex = Zeroizing::new(hex::encode(*dek));
        let pragma_sql = Zeroizing::new(format!(
            "PRAGMA cipher = 'chacha20'; PRAGMA key = \"x'{}'\"; PRAGMA busy_timeout = {SQLITE_BUSY_TIMEOUT_MS}; PRAGMA journal_mode = WAL; PRAGMA journal_size_limit = {}; PRAGMA synchronous = FULL; PRAGMA cache_size = -256; PRAGMA temp_store = MEMORY;",
            *dek_hex,
            crate::SQLITE_JOURNAL_SIZE_LIMIT_BYTES
        ));
        conn.execute_batch(&pragma_sql).map_err(|err| {
            StorageError::vault_key_mismatch(format!("unlock encrypted vault.db failed: {err}"))
        })?;

        let _: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(|err| {
                StorageError::vault_key_mismatch(format!("verify vault.db key failed: {err}"))
            })?;

        migrate_vault_db(&conn)?;

        self.gate
            .install_session_with_remaining_ttl(conn, dek, remaining_ttl_ms)
    }
}

fn map_vault_row_meta(row: &Row<'_>) -> rusqlite::Result<VaultRowMeta> {
    let cat_raw: String = row.get(4)?;
    let totp_raw: Zeroizing<String> = Zeroizing::new(row.get(5)?);
    let auto_submit: i64 = row.get(7)?;
    Ok(VaultRowMeta {
        id: VaultEntryId(row.get(0)?),
        title: row.get(1)?,
        username: row.get(2)?,
        login_url: row.get(3)?,
        category: VaultCategory::parse(&cat_raw),
        has_totp: has_valid_totp_secret(&totp_raw),
        note: row.get(6)?,
        auto_submit: auto_submit != 0,
        pinyin_index: row.get(8)?,
        updated_at_ms: row.get(9)?,
    })
}

fn map_vault_secret_detail(row: &Row<'_>) -> rusqlite::Result<VaultSecretDetail> {
    let cat_raw: String = row.get(5)?;
    let auto_submit: i64 = row.get(8)?;
    Ok(VaultSecretDetail {
        id: VaultEntryId(row.get(0)?),
        title: row.get(1)?,
        username: row.get(2)?,
        password: row.get(3)?,
        login_url: row.get(4)?,
        category: VaultCategory::parse(&cat_raw),
        totp_secret: row.get(6)?,
        note: row.get(7)?,
        auto_submit: auto_submit != 0,
    })
}

fn map_vault_row(row: &Row<'_>) -> rusqlite::Result<VaultEntry> {
    let cat_raw: String = row.get(5)?;
    let auto_submit: i64 = row.get(8)?;
    Ok(VaultEntry {
        id: VaultEntryId(row.get(0)?),
        title: row.get(1)?,
        username: row.get(2)?,
        password: row.get(3)?,
        login_url: row.get(4)?,
        category: VaultCategory::parse(&cat_raw),
        totp_secret: row.get(6)?,
        note: row.get(7)?,
        auto_submit: auto_submit != 0,
        pinyin_index: row.get(9)?,
        updated_at_ms: row.get(10)?,
    })
}

#[cfg(test)]
#[path = "vault_tests.rs"]
mod tests;
