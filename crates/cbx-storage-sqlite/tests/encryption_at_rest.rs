//! Integration tests verifying `ChaCha20-Poly1305` page encryption at rest, in-memory temporary
//! table enforcement (`PRAGMA temp_store = 2`), deduplication, and retention pruning exemptions.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cbx_model::{BlobStorePort, ClipKind, RetentionPolicy, SecretStore, SmartSubtype};
use cbx_storage_blob::{BlobStore, CryptoKeys, sha256_hex};
use cbx_storage_sqlite::{HistoryStore, NewClipRecord, OsSecretStore};
use rusqlite::Connection;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "cbx_it_enc_{label}_{}_{}",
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
fn encryption_at_rest_hides_plaintext_fts_index_and_enforces_memory_temp_store() -> TestResult {
    let dir = TempDirGuard::new("enc_rest")?;
    let db_path = dir.path().join("history.db");
    let blob_dir = dir.path().join("blobs");

    let secret_store = OsSecretStore::local_file_only(dir.path());
    let master = secret_store.get_or_create_master_key()?;
    let keys = CryptoKeys::derive_from_master(&master)?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(blob_dir, keys.blob_key.clone())?);
    let store = HistoryStore::open(&db_path, &keys.db_key_hex, blobs)?;

    // Verify PRAGMA temp_store resolves to 2 (MEMORY) on the live history connection.
    assert_eq!(store.pragma_temp_store()?, 2);

    let sensitive_marker = "TOP_SECRET_CLIPBOARD_TOKEN_XYZ_987654";
    store.upsert_item(&NewClipRecord {
        content_hash: sha256_hex(sensitive_marker.as_bytes()),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: sensitive_marker.to_owned(),
        search_text: sensitive_marker.to_owned(),
        pinyin_index: String::new(),
        payload_inline: Some(sensitive_marker.to_owned()),
        blob_ref: None,
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: Some("IntegrationTest".to_owned()),
        source_app_id: Some("test.app".to_owned()),
        byte_size: sensitive_marker.len() as u64,
        timestamp_ms: 1_763_800_000_000,
    })?;

    store.checkpoint_wal_passive();
    drop(store);

    // 1. Raw database bytes on disk must never contain plaintext or FTS tokens.
    let raw_db = fs::read(&db_path)?;
    assert!(
        !raw_db
            .windows(sensitive_marker.len())
            .any(|w| w == sensitive_marker.as_bytes())
    );

    // 2. Opening without key must fail.
    let unkeyed = Connection::open(&db_path)?;
    assert!(
        unkeyed
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r
                .get::<_, i64>(0))
            .is_err()
    );

    // 3. Opening with wrong key must fail.
    let wrong_keys = CryptoKeys::derive_from_master(&[0x11u8; 32])?;
    let wrong_blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(
        dir.path().join("blobs"),
        wrong_keys.blob_key,
    )?);
    assert!(HistoryStore::open(&db_path, &wrong_keys.db_key_hex, wrong_blobs).is_err());

    Ok(())
}

#[test]
fn deduplication_and_retention_exempt_pinned_items() -> TestResult {
    let dir = TempDirGuard::new("retention")?;
    let db_path = dir.path().join("history.db");
    let keys = CryptoKeys::derive_from_master(&[0x55u8; 32])?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(
        dir.path().join("blobs"),
        keys.blob_key.clone(),
    )?);
    let store = HistoryStore::open(&db_path, &keys.db_key_hex, blobs)?;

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
    })?;

    assert!(store.toggle_pin(id1)?);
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
    })?;

    let policy = RetentionPolicy {
        max_days: 30,
        max_items: 2000,
        max_item_bytes: 1024 * 1024,
    };
    let pruned = store.prune_retention(&policy, 500 + 35 * 86_400_000)?;
    assert_eq!(pruned, 1);

    let loaded = store.get_item(id1)?;
    assert!(loaded.summary.is_pinned);
    assert_eq!(loaded.summary.alias, "keep-forever");
    assert_eq!(loaded.summary.use_count, 2);

    Ok(())
}

#[test]
fn retention_zero_disables_day_and_item_pruning() -> TestResult {
    let dir = TempDirGuard::new("retention_zero")?;
    let db_path = dir.path().join("history.db");
    let keys = CryptoKeys::derive_from_master(&[0x66u8; 32])?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(
        dir.path().join("blobs"),
        keys.blob_key.clone(),
    )?);
    let store = HistoryStore::open(&db_path, &keys.db_key_hex, blobs)?;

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
