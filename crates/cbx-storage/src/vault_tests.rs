//! Unit and property tests for [`VaultStore`] session locking, timeout gating, and envelope recovery.

use std::path::Path;
use std::sync::Mutex;

use proptest::prelude::*;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Default)]
struct MemorySecretStore {
    trusted_dek: Mutex<Option<Vec<u8>>>,
}

impl SecretStore for MemorySecretStore {
    fn get_or_create_master_key(&self) -> Result<Zeroizing<Vec<u8>>, StorageError> {
        Ok(Zeroizing::new(vec![0xAB; 32]))
    }

    fn save_vault_trusted_dek(&self, dek: &[u8]) -> Result<(), StorageError> {
        let mut guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::Keyring("memory secret mutex poisoned".to_owned()))?;
        *guard = Some(dek.to_vec());
        Ok(())
    }

    fn load_vault_trusted_dek(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
        let guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::Keyring("memory secret mutex poisoned".to_owned()))?;
        Ok(guard.clone().map(Zeroizing::new))
    }

    fn clear_vault_trusted_dek(&self) -> Result<(), StorageError> {
        let mut guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::Keyring("memory secret mutex poisoned".to_owned()))?;
        *guard = None;
        Ok(())
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "cbx_vault_{label}_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn seed_legacy_envelopeless_vault(
    store: &VaultStore,
    secret_store: &dyn SecretStore,
) -> Result<(), StorageError> {
    let mut arr = Zeroizing::new([0u8; DEK_LEN]);
    rand::rng().fill_bytes(&mut *arr);
    secret_store.save_vault_trusted_dek(&*arr)?;
    store.open_with_dek(arr)
}

#[test]
fn trusted_vault_upgrades_to_passphrase_without_clobbering_existing_entries() -> TestResult {
    let dir = TempDirGuard::new("upgrade")?;
    let store = VaultStore::new(dir.path().join("vault.db"));
    store.set_lock_config(VaultUnlockPolicy::OncePerSession, 10);
    let secrets = MemorySecretStore::default();

    seed_legacy_envelopeless_vault(&store, &secrets)?;
    assert_eq!(store.pragma_temp_store()?, 2);
    let draft = VaultEntryDraft {
        title: "GitHub".to_owned(),
        username: "octocat".to_owned(),
        password: "secret-password".to_owned(),
        login_url: "https://github.com/login".to_owned(),
        category: VaultCategory::Work,
        totp_secret: "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".to_owned(),
        note: "prod".to_owned(),
        auto_submit: true,
    };
    let entry_id = store.create_entry(&draft, "github", 1000)?;
    store.lock();

    store.attach_passphrase_via_trusted(b"12345678", &secrets, true)?;
    assert!(store.has_passphrase_envelope());
    assert_eq!(store.list_row_metas("")?.len(), 1);

    store.lock();
    store.unlock_with_passphrase(b"12345678")?;
    let detail = store.get_secret_detail(entry_id)?;
    assert_eq!(detail.username, "octocat");
    assert_eq!(detail.login_url, "https://github.com/login");
    assert_eq!(detail.category, VaultCategory::Work);
    assert_eq!(detail.totp_secret, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");

    let metas = store.list_row_metas("")?;
    assert_eq!(metas[0].category, VaultCategory::Work);
    assert!(metas[0].has_totp);

    store.lock();
    assert!(store.unlock_with_passphrase(b"99999999").is_err());
    Ok(())
}

#[test]
fn init_with_passphrase_refuses_to_clobber_existing_db_and_reset_recovers() -> TestResult {
    let dir = TempDirGuard::new("no_clobber")?;
    let store = VaultStore::new(dir.path().join("vault.db"));
    let secrets = MemorySecretStore::default();

    seed_legacy_envelopeless_vault(&store, &secrets)?;
    store.lock();
    secrets.clear_vault_trusted_dek()?;

    assert!(store.init_with_passphrase(b"1234", Some(&secrets)).is_err());
    assert!(!store.has_passphrase_envelope());
    assert!(secrets.load_vault_trusted_dek()?.is_none());

    store.reset_vault(&secrets)?;
    assert!(!store.exists());
    store.init_with_passphrase(b"12345678", Some(&secrets))?;
    assert!(store.has_passphrase_envelope());
    assert!(store.list_row_metas("")?.is_empty());
    Ok(())
}

#[test]
fn vault_db_sets_busy_timeout_and_waits_out_transient_write_lock() -> TestResult {
    let dir = TempDirGuard::new("busy_timeout")?;
    let db_path = dir.path().join("vault.db");
    let store = VaultStore::new(db_path.clone());
    let secrets = MemorySecretStore::default();
    store.init_with_passphrase(b"busy-master-pass", Some(&secrets))?;

    let (timeout_ms, journal_limit): (i64, i64) =
        store
            .gate
            .with_session(SessionAccessMode::PassiveRead, |s| {
                let b = s.conn.query_row("PRAGMA busy_timeout;", [], |r| r.get(0));
                let l = s
                    .conn
                    .query_row("PRAGMA journal_size_limit;", [], |r| r.get(0));
                b.and_then(|bv| l.map(|lv| (bv, lv)))
                    .map_err(|e| StorageError::Database(e.to_string()))
            })?;
    assert_eq!(
        (timeout_ms, journal_limit),
        (5_000, crate::SQLITE_JOURNAL_SIZE_LIMIT_BYTES)
    );

    let raw_dek = secrets
        .load_vault_trusted_dek()?
        .ok_or_else(|| std::io::Error::other("missing trusted DEK"))?;
    let dek_hex = hex::encode(&*raw_dek);
    let (tx, rx) = std::sync::mpsc::channel();
    let lock_path = db_path.clone();
    let locker = std::thread::spawn(move || -> Result<(), String> {
        let conn = Connection::open(&lock_path).map_err(|e| e.to_string())?;
        conn.execute_batch(&format!(
            "PRAGMA cipher = 'chacha20'; PRAGMA key = \"x'{dek_hex}'\";"
        ))
        .map_err(|e| e.to_string())?;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|e| e.to_string())?;
        tx.send(()).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(150));
        conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
        Ok(())
    });

    rx.recv()?;
    let draft = VaultEntryDraft::basic("BusyTimeoutEntry", "tester", "secret", "lock test", false);
    store.create_entry(&draft, "busytimeout", 2_000)?;
    locker
        .join()
        .map_err(|_| std::io::Error::other("locker thread panicked"))?
        .map_err(std::io::Error::other)?;
    assert_eq!(store.export_all_entries()?.len(), 1);
    Ok(())
}

#[test]
fn export_all_entries_returns_all_records_beyond_2000_cap() -> TestResult {
    let dir = TempDirGuard::new("export_all_over_2000")?;
    let store = VaultStore::new(dir.path().join("vault.db"));
    store.set_lock_config(VaultUnlockPolicy::OncePerSession, 10);
    let secrets = MemorySecretStore::default();
    store.init_with_passphrase(b"export-master-pass", Some(&secrets))?;

    const TOTAL: usize = 2_005;
    store
        .gate
        .with_session(SessionAccessMode::ActiveUserAction, |sess| {
            let tx = sess
                .conn
                .transaction()
                .map_err(|e| StorageError::Database(e.to_string()))?;
            {
                let mut stmt = tx
                    .prepare(
                        "INSERT INTO vault_entries (title, username, password, note, auto_submit, pinyin_index, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)",
                    )
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                for i in 0..TOTAL {
                    stmt.execute(params![
                        format!("Entry-{i:04}"),
                        format!("user-{i:04}"),
                        format!("pass-{i:04}"),
                        "bulk",
                        "entry",
                        i as i64,
                    ])
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                }
            }
            tx.commit()
                .map_err(|e| StorageError::Database(e.to_string()))?;
            Ok(())
        })?;

    assert_eq!(store.list_row_metas("")?.len(), TOTAL);
    assert_eq!(store.export_all_entries()?.len(), TOTAL);
    Ok(())
}

#[test]
fn every_unlocked_operation_enforces_timeout_without_resurrecting_expired_session() -> TestResult {
    let dir = TempDirGuard::new("timeout_all_ops")?;
    let store = VaultStore::new(dir.path().join("vault.db"));
    store.set_lock_config(VaultUnlockPolicy::PromptWithTimeout, 1);
    let secrets = MemorySecretStore::default();

    store.init_with_passphrase(b"pass-secure-1", None)?;
    let entry_id = store.create_entry(
        &VaultEntryDraft::basic("Primary", "alice", "pw-1", "note", false),
        "primary",
        1_000,
    )?;
    let extra = VaultEntryDraft::basic("Second", "bob", "pw-2", "note2", true);

    let expire = |s: &VaultStore| -> Result<(), Box<dyn std::error::Error>> {
        s.unlock_with_passphrase(b"pass-secure-1")?;
        assert!(
            s.gate
                .backdate_last_active_for_test(Duration::from_secs(65))
        );
        Ok(())
    };

    // Every read, write, export, and key-management operation must reject expired sessions
    // and immediately clear the in-memory DEK without resurrecting the session.
    expire(&store)?;
    assert!(matches!(
        store.list_row_metas(""),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.get_secret_detail(entry_id),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.get_secret_detail_passive(entry_id),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.export_all_entries(),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.create_entry(&extra, "second", 2_000),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.update_entry(entry_id, &extra, "second", 2_000),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.toggle_auto_submit(entry_id, 2_000),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.delete_entry(entry_id),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.attach_passphrase_while_unlocked(b"hijack-pass"),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    expire(&store)?;
    assert!(matches!(
        store.enable_trusted_cache(&secrets),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());
    assert!(secrets.load_vault_trusted_dek()?.is_none());

    expire(&store)?;
    assert!(matches!(
        store.pragma_temp_store(),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());

    // Tightening timeout via set_lock_config and passive expire_if_timed_out must immediately
    // lock and clear the session.
    store.set_lock_config(VaultUnlockPolicy::OncePerSession, 10);
    store.unlock_with_passphrase(b"pass-secure-1")?;
    assert!(
        store
            .gate
            .backdate_last_active_for_test(Duration::from_secs(125))
    );
    assert!(store.is_unlocked());
    assert!(store.set_lock_config(VaultUnlockPolicy::PromptWithTimeout, 2));
    assert!(!store.is_unlocked());

    store.unlock_with_passphrase(b"pass-secure-1")?;
    assert!(
        store
            .gate
            .backdate_last_active_for_test(Duration::from_secs(125))
    );
    assert!(store.expire_if_timed_out());
    assert!(!store.is_unlocked());
    assert!(!store.expire_if_timed_out());

    Ok(())
}

#[test]
fn passive_reads_never_renew_idle_timeout_while_active_user_ops_do() -> TestResult {
    let dir = TempDirGuard::new("passive_vs_active_renewal")?;
    let store = VaultStore::new(dir.path().join("vault.db"));
    store.set_lock_config(VaultUnlockPolicy::PromptWithTimeout, 5);
    store.init_with_passphrase(b"pass-secure-2", None)?;
    let entry_id = store.create_entry(
        &VaultEntryDraft::basic("TOTP Account", "user", "pw", "note", false),
        "totp",
        1_000,
    )?;

    assert!(
        store
            .gate
            .backdate_last_active_for_test(Duration::from_secs(120))
    );
    let backdated_clock = store.gate.idle_clock_for_test();

    // Passive reads and maintenance calls must preserve the exact idle clock state.
    assert!(store.is_unlocked());
    assert!(store.remaining_unlock_seconds().is_some_and(|s| s <= 185));
    assert_eq!(store.list_row_metas("")?.len(), 1);
    assert_eq!(store.get_secret_detail_passive(entry_id)?.password, "pw");
    assert_eq!(store.pragma_temp_store()?, 2);
    store.shrink_memory();
    store.checkpoint_wal_passive();
    assert_eq!(store.gate.idle_clock_for_test(), backdated_clock);

    // Explicit user action while active renews last_active_at and zeroes prior_idle_elapsed.
    assert_eq!(store.get_secret_detail(entry_id)?.password, "pw");
    let renewed = store.gate.idle_clock_for_test();
    assert!(renewed.is_some_and(|(_, prior)| prior.is_zero()));
    assert!(store.remaining_unlock_seconds().is_some_and(|s| s >= 295));
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn property_session_gate_never_resurrects_expired_sessions_or_renews_on_passive_reads(
        timeout_minutes in 1u32..=10,
        policy_idx in 0u8..=2,
        ops in prop::collection::vec((0u8..=4, 0u64..=180), 1..=20),
    ) {
        let dir = TempDirGuard::new("prop_gate")
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        let store = VaultStore::new(dir.path().join("vault.db"));
        let policy = match policy_idx {
            0 => VaultUnlockPolicy::PromptWithTimeout,
            1 => VaultUnlockPolicy::OncePerSession,
            _ => VaultUnlockPolicy::TrustedDeviceNoPrompt,
        };
        store.set_lock_config(policy, timeout_minutes);
        let mut dek = Zeroizing::new([0u8; DEK_LEN]);
        rand::rng().fill_bytes(&mut *dek);
        store
            .open_with_dek(dek)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        let id = store
            .create_entry(&VaultEntryDraft::basic("P", "u", "pw", "", false), "p", 1)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;

        let max_idle_secs = u64::from(timeout_minutes.max(1)) * 60;
        let mut unlocked = true;
        let mut simulated_idle_secs: u64 = 0;

        for (op, advance_secs) in ops {
            if unlocked && advance_secs > 0 {
                let adjusted = if policy == VaultUnlockPolicy::PromptWithTimeout
                    && simulated_idle_secs.saturating_add(advance_secs)
                        >= max_idle_secs.saturating_sub(2)
                    && simulated_idle_secs.saturating_add(advance_secs) <= max_idle_secs + 2
                {
                    advance_secs + 5
                } else {
                    advance_secs
                };
                let _ = store.gate.backdate_last_active_for_test(Duration::from_secs(adjusted));
                simulated_idle_secs = simulated_idle_secs.saturating_add(adjusted);
            }

            let expected_expired = unlocked
                && policy == VaultUnlockPolicy::PromptWithTimeout
                && simulated_idle_secs >= max_idle_secs;

            match op {
                0 => {
                    let res = store.list_row_metas("");
                    if !unlocked || expected_expired {
                        prop_assert!(matches!(res, Err(StorageError::VaultLocked)));
                        unlocked = false;
                    } else {
                        prop_assert!(res.is_ok());
                    }
                }
                1 => {
                    let res = store.get_secret_detail_passive(id);
                    if !unlocked || expected_expired {
                        prop_assert!(matches!(res, Err(StorageError::VaultLocked)));
                        unlocked = false;
                    } else {
                        prop_assert!(res.is_ok());
                    }
                }
                2 => {
                    let res = store.get_secret_detail(id);
                    if !unlocked || expected_expired {
                        prop_assert!(matches!(res, Err(StorageError::VaultLocked)));
                        unlocked = false;
                    } else {
                        prop_assert!(res.is_ok());
                        simulated_idle_secs = 0;
                    }
                }
                3 => {
                    let res = store.export_all_entries();
                    if !unlocked || expected_expired {
                        prop_assert!(matches!(res, Err(StorageError::VaultLocked)));
                        unlocked = false;
                    } else {
                        prop_assert!(res.is_ok());
                        simulated_idle_secs = 0;
                    }
                }
                _ => {
                    let transitioned = store.expire_if_timed_out();
                    prop_assert_eq!(transitioned, expected_expired);
                    if expected_expired {
                        unlocked = false;
                    }
                }
            }
        }
    }
}
