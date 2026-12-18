//! Integration tests verifying open standard plaintext SQLite 3 `history.db` storage,
//! zero-keyring 0ms startup, one-time crash-safe shadow decryption migration from legacy `v0.7.x`
//! encrypted databases and `CXB1`/`CXB2` `.enc` blobs, deduplication, and retention pruning.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cbx_model::{
    BlobStorePort, ClipItemId, ClipKind, FilterTab, RetentionPolicy, SmartSubtype, StorageError,
};
use cbx_storage::{
    BlobStore, CryptoKeys, HistoryStore, NewClipRecord, SQLITE3_PLAINTEXT_HEADER,
    create_legacy_encrypted_history_fixture, sha256_hex, write_legacy_encrypted_blob_fixture,
};
use rusqlite::{Connection, params};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "cbx_it_plain_hist_{label}_{}_{}",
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

#[test]
fn fresh_and_existing_plaintext_history_open_directly_with_zero_secret_store_calls() -> TestResult {
    let dir = TempDirGuard::new("plain_zero_keyring")?;
    let db_path = dir.path().join("history.db");
    let blob_dir = dir.path().join("blobs");

    let keyring_calls = AtomicUsize::new(0);
    let blobs = Arc::new(BlobStore::new(blob_dir)?);
    let (store, migrated) = HistoryStore::open_with_legacy_migration(&db_path, blobs, || {
        keyring_calls.fetch_add(1, Ordering::SeqCst);
        Err(StorageError::Keyring(
            "fresh plaintext history must never touch OS keyring".to_owned(),
        ))
    })?;
    assert!(!migrated);
    assert_eq!(keyring_calls.load(Ordering::SeqCst), 0);
    assert_eq!(store.pragma_temp_store()?, 2);

    let marker = "OPEN_SQLITE3_CLIPBOARD_RECORD_ALPHA";
    store.upsert_item(&NewClipRecord {
        content_hash: sha256_hex(marker.as_bytes()),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: marker.to_owned(),
        search_text: marker.to_owned(),
        pinyin_index: String::new(),
        payload_inline: Some(marker.to_owned()),
        blob_ref: None,
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: Some("IntegrationTest".to_owned()),
        source_app_id: Some("test.app".to_owned()),
        byte_size: marker.len() as u64,
        timestamp_ms: 1_763_800_000_000,
        formats: Vec::new(),
    })?;

    store.checkpoint_wal_passive();
    drop(store);

    // 1. On-disk database starts with the standard 16-byte `"SQLite format 3\0"` magic header.
    let raw_db = fs::read(&db_path)?;
    assert!(raw_db.starts_with(SQLITE3_PLAINTEXT_HEADER));

    // 2. External standard SQLite 3 clients can inspect `history.db` directly without any cipher key.
    let external_sqlite = Connection::open(&db_path)?;
    let count: i64 =
        external_sqlite.query_row("SELECT count(*) FROM clip_items", [], |r| r.get(0))?;
    assert_eq!(count, 1);

    // 3. Subsequent startup on the existing plaintext database also makes zero keyring calls.
    let blobs_reopen = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let (reopened, migrated_again) =
        HistoryStore::open_with_legacy_migration(&db_path, blobs_reopen, || {
            keyring_calls.fetch_add(1, Ordering::SeqCst);
            Err(StorageError::Keyring(
                "existing plaintext history must never touch OS keyring".to_owned(),
            ))
        })?;
    assert!(!migrated_again);
    assert_eq!(keyring_calls.load(Ordering::SeqCst), 0);
    assert_eq!(reopened.total_count()?, 1);

    Ok(())
}

#[test]
fn legacy_v07_encrypted_history_and_enc_blobs_migrate_losslessly_via_shadow_db() -> TestResult {
    let dir = TempDirGuard::new("legacy_shadow_migrate")?;
    let db_path = dir.path().join("history.db");
    let blob_dir = dir.path().join("blobs");
    let legacy_keys = CryptoKeys::derive_from_master(&[0x7Au8; 32])?;

    // 1. Write both legacy CXB1 (raw) and CXB2 (LZ77-compressed) encrypted `.enc` blobs.
    let raw_blob_payload = b"short-legacy-encrypted-blob-payload";
    let raw_blob_hash = write_legacy_encrypted_blob_fixture(
        &blob_dir,
        &legacy_keys.blob_key,
        raw_blob_payload,
        false,
    )?;
    let compressed_blob_payload = "legacy-compressed-markdown-section-line\n".repeat(48);
    let comp_blob_hash = write_legacy_encrypted_blob_fixture(
        &blob_dir,
        &legacy_keys.blob_key,
        compressed_blob_payload.as_bytes(),
        true,
    )?;

    // 2. Build a byte-authentic legacy `sqlite3mc` ChaCha20 encrypted `history.db` fixture
    // containing groups, favorites, top-pin ordering, aliases, OCR text, frecency, and blob refs.
    {
        let legacy_conn =
            create_legacy_encrypted_history_fixture(&db_path, &legacy_keys.db_key_hex)?;
        legacy_conn.execute(
            "INSERT INTO groups (id, name, color, sort_order, created_at)
             VALUES (1, 'Backend Secrets', '#2563EB', 1, 1000)",
            [],
        )?;
        legacy_conn.execute(
            "INSERT INTO clip_items (
                id, content_hash, kind, detected_subtype, detected_lang,
                preview_text, search_text, pinyin_index, ocr_text, alias,
                payload_inline, blob_ref, thumb_ref, meta_json,
                source_app_name, source_app_id, is_pinned, group_id,
                use_count, byte_size, created_at, updated_at,
                pin_order, paste_count, last_pasted_at, paste_apps_json
             ) VALUES (
                10, ?1, 'text', 'code', 'rust',
                'fn legacy_migrated()', 'fn legacy_migrated() 迁移成功', 'qianyi', 'OCR_HEADER', 'important-note',
                NULL, ?2, ?3, '{\"lines\":48}',
                'RustRover', 'com.jetbrains.rustrover', 1, 1,
                7, ?4, 1500, 2500,
                1, 4, 2400, '{\"vscode\":3,\"terminal\":1}'
             )",
            params![
                comp_blob_hash,
                comp_blob_hash,
                raw_blob_hash,
                compressed_blob_payload.len() as i64,
            ],
        )?;
        let _ = legacy_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    // Confirm on-disk file is genuinely encrypted (does NOT start with `"SQLite format 3\0"`).
    let encrypted_bytes = fs::read(&db_path)?;
    assert!(!encrypted_bytes.starts_with(SQLITE3_PLAINTEXT_HEADER));
    assert!(HistoryStore::open(&db_path, Arc::new(BlobStore::new(blob_dir.clone())?)).is_err());

    // 3. Wrong legacy key aborts cleanly without clobbering the original encrypted database or `.enc` blobs.
    let wrong_keys = CryptoKeys::derive_from_master(&[0x19u8; 32])?;
    assert!(
        HistoryStore::open_with_legacy_migration(
            &db_path,
            Arc::new(BlobStore::new(blob_dir.clone())?),
            || Ok(wrong_keys),
        )
        .is_err()
    );
    assert_eq!(fs::read(&db_path)?, encrypted_bytes);

    // 4. Correct legacy key performs one-time shadow decryption migration with zero data loss.
    let key_load_calls = AtomicUsize::new(0);
    let blobs = Arc::new(BlobStore::new(blob_dir.clone())?);
    let (store, migrated) =
        HistoryStore::open_with_legacy_migration(&db_path, Arc::clone(&blobs), || {
            key_load_calls.fetch_add(1, Ordering::SeqCst);
            Ok(legacy_keys)
        })?;
    assert!(migrated);
    assert_eq!(key_load_calls.load(Ordering::SeqCst), 1);

    // Verify all metadata, pin_order, group, alias, OCR, FTS search, and decrypted blobs survived.
    let groups = store.list_groups()?;
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "Backend Secrets");

    let item = store.get_item(ClipItemId(10))?;
    assert!(item.summary.is_favorite);
    assert_eq!(item.summary.pin_order, Some(1));
    assert_eq!(item.summary.alias, "important-note");
    assert_eq!(item.summary.ocr_text, "OCR_HEADER");
    assert_eq!(item.summary.use_count, 7);
    assert_eq!(
        blobs.get_bytes(&comp_blob_hash)?,
        compressed_blob_payload.as_bytes()
    );
    assert_eq!(blobs.get_bytes(&raw_blob_hash)?, raw_blob_payload);

    // Legacy `.enc` files were cleaned up after `.blob` promotion.
    assert!(
        !blob_dir
            .join(&comp_blob_hash[..2])
            .join(format!("{comp_blob_hash}.enc"))
            .exists()
    );
    assert!(
        blob_dir
            .join(&comp_blob_hash[..2])
            .join(format!("{comp_blob_hash}.blob"))
            .is_file()
    );

    // Verify FTS5 index works on the newly migrated plaintext database.
    let fts_hits = store.query_search_candidates(FilterTab::All, None, "迁移成功", false, 10)?;
    assert_eq!(fts_hits.len(), 1);
    assert_eq!(fts_hits[0].summary.id, ClipItemId(10));
    assert_eq!(fts_hits[0].paste_count, 4);

    store.checkpoint_wal_passive();
    drop(store);

    // 5. File on disk is now standard plaintext SQLite 3, and reopening makes 0 keyring calls.
    assert!(fs::read(&db_path)?.starts_with(SQLITE3_PLAINTEXT_HEADER));
    let (reopened, migrated_second_time) =
        HistoryStore::open_with_legacy_migration(&db_path, blobs, || {
            key_load_calls.fetch_add(1, Ordering::SeqCst);
            Err(StorageError::Keyring(
                "already-decrypted database must never invoke legacy key loader".to_owned(),
            ))
        })?;
    assert!(!migrated_second_time);
    assert_eq!(key_load_calls.load(Ordering::SeqCst), 1);
    assert_eq!(reopened.total_count()?, 1);

    Ok(())
}

#[test]
fn deduplication_and_retention_exempt_pinned_items() -> TestResult {
    let dir = TempDirGuard::new("retention")?;
    let db_path = dir.path().join("history.db");
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let store = HistoryStore::open(&db_path, blobs)?;

    let id1 = store.upsert_item(&NewClipRecord {
        content_hash: sha256_hex(b"pinned-item"),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: "pinned-item".to_owned(),
        search_text: "pinned-item".to_owned(),
        pinyin_index: String::new(),
        payload_inline: Some("pinned-item".to_owned()),
        blob_ref: None,
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: None,
        source_app_id: None,
        byte_size: 11,
        timestamp_ms: 1000,
        formats: Vec::new(),
    })?;

    assert!(store.toggle_favorite(id1)?);
    store.update_alias(id1, "keep-forever")?;

    // Duplicate insertion bumps timestamp while preserving pin and alias.
    let id1_dup = store.upsert_item(&NewClipRecord {
        content_hash: sha256_hex(b"pinned-item"),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: "pinned-item".to_owned(),
        search_text: "pinned-item".to_owned(),
        pinyin_index: String::new(),
        payload_inline: Some("pinned-item".to_owned()),
        blob_ref: None,
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: Some("Terminal".to_owned()),
        source_app_id: None,
        byte_size: 11,
        timestamp_ms: 2000,
        formats: Vec::new(),
    })?;
    assert_eq!(id1, id1_dup);

    // Insert an old unpinned item that should be pruned.
    store.upsert_item(&NewClipRecord {
        content_hash: sha256_hex(b"old-unpinned"),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: "old-unpinned".to_owned(),
        search_text: "old-unpinned".to_owned(),
        pinyin_index: String::new(),
        payload_inline: Some("old-unpinned".to_owned()),
        blob_ref: None,
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: None,
        source_app_id: None,
        byte_size: 12,
        timestamp_ms: 500,
        formats: Vec::new(),
    })?;

    let policy = RetentionPolicy {
        max_days: 30,
        max_items: 2000,
        max_item_bytes: 1024 * 1024,
    };
    let pruned = store.prune_retention(&policy, 500 + 35 * 86_400_000)?;
    assert_eq!(pruned, 1);

    let loaded = store.get_item(id1)?;
    assert!(loaded.summary.is_favorite);
    assert_eq!(loaded.summary.alias, "keep-forever");
    assert_eq!(loaded.summary.use_count, 2);

    Ok(())
}

#[test]
fn retention_zero_disables_day_and_item_pruning() -> TestResult {
    let dir = TempDirGuard::new("retention_zero")?;
    let db_path = dir.path().join("history.db");
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let store = HistoryStore::open(&db_path, blobs)?;

    for idx in 0..3u64 {
        let text = format!("item-{idx}");
        store.upsert_item(&NewClipRecord {
            content_hash: sha256_hex(text.as_bytes()),
            kind: ClipKind::Text,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            preview_text: text.clone(),
            search_text: text.clone(),
            pinyin_index: String::new(),
            payload_inline: Some(text.clone()),
            blob_ref: None,
            thumb_ref: None,
            meta_json: "{}".to_owned(),
            source_app_name: None,
            source_app_id: None,
            byte_size: text.len() as u64,
            timestamp_ms: 1_000 + (idx as i64) * 1_000,
            formats: Vec::new(),
        })?;
    }

    let far_future = 1_000 + 365 * 86_400_000;

    // 1. Both max_days = 0 and max_items = 0: never prune anything.
    let never_policy = RetentionPolicy {
        max_days: 0,
        max_items: 0,
        max_item_bytes: 1024 * 1024,
    };
    assert_eq!(store.prune_retention(&never_policy, far_future)?, 0);

    // 2. max_days = 0 with max_items = 2: skip age pruning, only cap by count.
    let count_only_policy = RetentionPolicy {
        max_days: 0,
        max_items: 2,
        max_item_bytes: 1024 * 1024,
    };
    assert_eq!(store.prune_retention(&count_only_policy, far_future)?, 1);

    // 3. max_days = 30 with max_items = 0: prune old items by age only.
    let days_only_policy = RetentionPolicy {
        max_days: 30,
        max_items: 0,
        max_item_bytes: 1024 * 1024,
    };
    assert_eq!(store.prune_retention(&days_only_policy, far_future)?, 2);

    Ok(())
}
