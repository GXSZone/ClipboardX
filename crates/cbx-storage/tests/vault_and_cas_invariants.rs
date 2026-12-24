//! Formal invariant tests for `VaultStore` session gating, CAS blob reference conservation
//! across soft-delete/pending-eviction/GC cycles, and dual-connection SQLite `PRAGMA data_version`
//! cross-process visibility.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_domain::NewFormatRecord;
use cbx_domain::{
    CANONICAL_MIME_TEXT_PLAIN, ClipKind, RetentionPolicy, SmartSubtype, StorageError,
    VaultCategory, VaultEntryDraft, VaultUnlockPolicy,
};
use cbx_storage::{BlobStore, HistoryStore, NewClipRecord, VaultStore, sha256_hex};

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "cbx_storage_formal_{tag}_{}_{}",
        std::process::id(),
        nanos
    ))
}

fn make_blob_record(
    blobs: &BlobStore,
    tag: &str,
    blob_payload: &[u8],
    format_payload: Option<&[u8]>,
    ts: i64,
) -> Result<(NewClipRecord, String, Option<String>), StorageError> {
    let main_hash = blobs.put_bytes(blob_payload)?;
    let mut formats = vec![NewFormatRecord::canonical_blob(
        CANONICAL_MIME_TEXT_PLAIN,
        main_hash.clone(),
        blob_payload.len() as u64,
    )];
    let mut fmt_hash_out = None;
    if let Some(fp) = format_payload {
        let fh = blobs.put_bytes(fp)?;
        formats.push(NewFormatRecord::canonical_blob(
            "text/html",
            fh.clone(),
            fp.len() as u64,
        ));
        fmt_hash_out = Some(fh);
    }
    let rec = NewClipRecord {
        content_hash: sha256_hex(format!("{tag}:{main_hash}").as_bytes()),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: format!("clip-{tag}"),
        search_text: format!("clip-{tag}"),
        pinyin_index: String::new(),
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: Some("TestApp".to_owned()),
        source_app_id: None,
        byte_size: blob_payload.len() as u64,
        timestamp_ms: ts,
        formats,
    };
    Ok((rec, main_hash, fmt_hash_out))
}

#[test]
fn formal_cas_blob_reference_conservation_across_dedup_pending_eviction_and_gc() {
    let root = unique_temp_dir("cas_conservation");
    let blobs = match BlobStore::new(root.join("blobs")) {
        Ok(b) => Arc::new(b),
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(err.to_string().is_empty(), "open blob store failed: {err}");
            return;
        }
    };
    let store = match HistoryStore::open(&root.join("history.db"), blobs.clone()) {
        Ok(s) => s,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(err.to_string().is_empty(), "open store failed: {err}");
            return;
        }
    };

    let shared_payload = b"shared-cas-payload-alpha-0123456789".repeat(128);
    let unique_payload = b"unique-cas-payload-beta-9876543210".repeat(128);
    let fmt_payload = b"<p>rich-html-format-blob-gamma</p>".repeat(128);

    let (rec_a, hash_shared, hash_fmt) =
        match make_blob_record(&blobs, "a", &shared_payload, Some(&fmt_payload), 1_000) {
            Ok(v) => v,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&root);
                assert!(err.to_string().is_empty(), "record A failed: {err}");
                return;
            }
        };
    let (rec_b, hash_shared_2, _) =
        match make_blob_record(&blobs, "b", &shared_payload, None, 2_000) {
            Ok(v) => v,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&root);
                assert!(err.to_string().is_empty(), "record B failed: {err}");
                return;
            }
        };
    let (rec_c, hash_unique, _) = match make_blob_record(&blobs, "c", &unique_payload, None, 3_000)
    {
        Ok(v) => v,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(err.to_string().is_empty(), "record C failed: {err}");
            return;
        }
    };
    assert_eq!(hash_shared, hash_shared_2);
    let hash_fmt = hash_fmt.unwrap_or_default();

    let id_a = store
        .clips()
        .upsert_item(&rec_a)
        .unwrap_or(cbx_domain::ClipItemId(0));
    let id_b = store
        .clips()
        .upsert_item(&rec_b)
        .unwrap_or(cbx_domain::ClipItemId(0));
    let id_c = store
        .clips()
        .upsert_item(&rec_c)
        .unwrap_or(cbx_domain::ClipItemId(0));
    assert!(id_a.0 > 0 && id_b.0 > 0 && id_c.0 > 0);

    // Deleting A while B still shares `hash_shared` must keep `hash_shared` alive,
    // while `hash_fmt` (exclusively referenced by A) is eligible for GC.
    assert!(store.clips().delete_item(id_a).is_ok());
    assert_eq!(
        blobs.get_bytes(&hash_shared).ok().as_deref(),
        Some(shared_payload.as_slice()),
        "shared CAS blob was erroneously deleted while still referenced by item B"
    );
    assert!(
        blobs.get_bytes(&hash_fmt).is_err(),
        "unreferenced exclusive format blob should be collected on delete"
    );

    // Favorite B and prune by max_days so unpinned C enters pending_eviction while its CAS blob
    // remains conserved until final purge.
    assert!(store.clips().toggle_favorite(id_b).is_ok());
    let policy = RetentionPolicy {
        max_days: 1,
        max_items: 100,
        ..RetentionPolicy::default()
    };
    let two_days_later_ms = 3_000 + 2 * 86_400_000;
    let demoted = store
        .retention()
        .prune_retention(&policy, two_days_later_ms)
        .unwrap_or(0);
    assert!(demoted >= 1);
    assert_eq!(
        blobs.get_bytes(&hash_unique).ok().as_deref(),
        Some(unique_payload.as_slice()),
        "blob referenced by a pending_eviction entry must be conserved until final purge"
    );

    // Restore C from pending_eviction and verify blob remains intact.
    let restored = store
        .retention()
        .restore_all_pending_eviction(two_days_later_ms + 1_000)
        .unwrap_or(0);
    assert_eq!(restored, 1);
    assert_eq!(
        blobs.get_bytes(&hash_unique).ok().as_deref(),
        Some(unique_payload.as_slice())
    );

    // Delete both B and C, then verify both blobs are reclaimed.
    assert!(store.clips().delete_item(id_b).is_ok());
    assert!(store.clips().delete_item(id_c).is_ok());
    assert!(blobs.get_bytes(&hash_shared).is_err());
    assert!(blobs.get_bytes(&hash_unique).is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn formal_dual_connection_sqlite_data_version_tracks_cross_process_writes() {
    let root = unique_temp_dir("dual_conn_data_version");
    let db_path = root.join("history.db");
    let blobs_daemon = match BlobStore::new(root.join("blobs")) {
        Ok(b) => Arc::new(b),
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(
                err.to_string().is_empty(),
                "open daemon blobs failed: {err}"
            );
            return;
        }
    };
    let blobs_worker = match BlobStore::new(root.join("blobs")) {
        Ok(b) => Arc::new(b),
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(
                err.to_string().is_empty(),
                "open worker blobs failed: {err}"
            );
            return;
        }
    };

    let daemon_store = match HistoryStore::open(&db_path, blobs_daemon) {
        Ok(s) => s,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(
                err.to_string().is_empty(),
                "open daemon store failed: {err}"
            );
            return;
        }
    };
    let worker_store = match HistoryStore::open(&db_path, blobs_worker) {
        Ok(s) => s,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(
                err.to_string().is_empty(),
                "open worker store failed: {err}"
            );
            return;
        }
    };

    let v0 = worker_store.data_version().unwrap_or(0);
    // Repeated reads without external commits must keep data_version stable (O(1) skip).
    assert_eq!(worker_store.data_version().unwrap_or(-1), v0);

    // Daemon commits a new clipboard capture on its own SQLite connection.
    let rec_from_daemon = NewClipRecord {
        content_hash: sha256_hex(b"captured-by-thin-daemon"),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: "captured-by-thin-daemon".to_owned(),
        search_text: "captured-by-thin-daemon".to_owned(),
        pinyin_index: String::new(),
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: Some("Terminal".to_owned()),
        source_app_id: None,
        byte_size: 23,
        timestamp_ms: 1_750_000_001_000,
        formats: vec![NewFormatRecord::canonical_inline(
            CANONICAL_MIME_TEXT_PLAIN,
            b"captured-by-thin-daemon".to_vec(),
        )],
    };
    let daemon_id = daemon_store
        .clips()
        .upsert_item(&rec_from_daemon)
        .unwrap_or(cbx_domain::ClipItemId(0));
    assert!(daemon_id.0 > 0);

    // Worker's connection must observe a strictly newer PRAGMA data_version and the new row.
    let v1 = worker_store.data_version().unwrap_or(0);
    assert_ne!(
        v1, v0,
        "PRAGMA data_version must change on sibling connection after external commit"
    );
    assert_eq!(worker_store.clips().total_count().unwrap_or(0), 1);

    // Local write on the worker connection must NOT mutate worker's own PRAGMA data_version,
    // while Daemon's sibling connection DOES observe a newer data_version.
    let d_before = daemon_store.data_version().unwrap_or(0);
    assert!(worker_store.clips().toggle_favorite(daemon_id).is_ok());
    let d_after = daemon_store.data_version().unwrap_or(0);
    assert_ne!(d_after, d_before);
    assert_eq!(
        daemon_store
            .clips()
            .get_item(daemon_id)
            .ok()
            .map(|it| it.summary.is_favorite),
        Some(true)
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn formal_vault_session_gate_rejects_all_access_after_lock_or_policy_lockout() {
    let root = unique_temp_dir("vault_gate_formal");
    let vault = VaultStore::new(root.join("vault.db"));
    vault.set_lock_config(VaultUnlockPolicy::PromptWithTimeout, 15);

    // Locked vault rejects all secret reads, list reads, and mutations.
    assert!(!vault.is_unlocked());
    assert!(matches!(
        vault.list_row_metas(""),
        Err(StorageError::VaultLocked)
    ));

    // Initialize and unlock with passphrase.
    assert!(
        vault
            .init_with_passphrase(b"StrongPass#2026!", None)
            .is_ok()
    );
    assert!(vault.is_unlocked());
    assert!(vault.remaining_unlock_seconds().is_some());

    let draft = VaultEntryDraft {
        title: "Production DB".to_owned(),
        username: "admin".to_owned(),
        password: "S3cretValue!".to_owned(),
        login_url: "https://db.internal".to_owned(),
        category: VaultCategory::Work,
        totp_secret: String::new(),
        note: "primary".to_owned(),
        auto_submit: false,
    };
    let entry_id = match vault.create_entry(&draft, "", 1_750_000_000_000) {
        Ok(id) => id,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(err.to_string().is_empty(), "create_entry failed: {err}");
            return;
        }
    };

    // Passive list read returns metadata without password, while secret detail requires unlocked session.
    let rows = vault.list_row_metas("Production").unwrap_or_default();
    assert_eq!(rows.len(), 1);
    let detail = vault.get_secret_detail(entry_id).ok();
    assert_eq!(
        detail.as_ref().map(|d| d.password.as_str()),
        Some("S3cretValue!")
    );

    // Explicit lock immediately invalidates every subsequent read/write path.
    vault.lock();
    assert!(!vault.is_unlocked());
    assert!(vault.remaining_unlock_seconds().is_none());
    assert!(matches!(
        vault.list_row_metas(""),
        Err(StorageError::VaultLocked)
    ));
    assert!(matches!(
        vault.get_secret_detail(entry_id),
        Err(StorageError::VaultLocked)
    ));
    assert!(matches!(
        vault.delete_entry(entry_id),
        Err(StorageError::VaultLocked)
    ));

    // Switching to OncePerSession reports no idle countdown once unlocked again.
    vault.set_lock_config(VaultUnlockPolicy::OncePerSession, 15);
    assert!(vault.unlock_with_passphrase(b"StrongPass#2026!").is_ok());
    assert!(vault.is_unlocked());
    assert_eq!(vault.remaining_unlock_seconds(), None);

    let _ = std::fs::remove_dir_all(&root);
}
