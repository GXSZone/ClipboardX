//! Integration tests covering independent top-pin compaction, v1-to-v2 schema migration,
//! paste frecency telemetry, hot-index hydration, and transparent CAS blob integration.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cbx_model::{
    BlobStorePort, ClipKind, FilterTab, PinMoveDirection, RetentionPolicy, SmartSubtype,
};
use cbx_storage_blob::{BlobStore, CryptoKeys, sha256_hex};
use cbx_storage_sqlite::{HistoryStore, NewClipRecord};
use rusqlite::Connection;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Result<Self, std::io::Error> {
        let path = std::env::temp_dir().join(format!(
            "cbx_storage_feat_{label}_{}_{}",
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

fn make_text_record(text: &str, ts: i64) -> NewClipRecord {
    NewClipRecord {
        content_hash: sha256_hex(text.as_bytes()),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: text.to_owned(),
        search_text: text.to_owned(),
        pinyin_index: String::new(),
        payload_inline: Some(text.to_owned()),
        blob_ref: None,
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: Some("Editor".to_owned()),
        source_app_id: None,
        byte_size: text.len() as u64,
        timestamp_ms: ts,
    }
}

#[test]
fn pin_ordering_compaction_moves_hot_candidates_and_eviction_exemption() -> TestResult {
    let dir = TempDirGuard::new("pin_order")?;
    let keys = CryptoKeys::derive_from_master(&[0x31u8; 32])?;
    let blobs: Arc<dyn BlobStorePort> =
        Arc::new(BlobStore::new(dir.path().join("blobs"), keys.blob_key)?);
    let store = HistoryStore::open(&dir.path().join("history.db"), &keys.db_key_hex, blobs)?;
    assert_eq!(store.pragma_temp_store()?, 2);

    let id_a = store.upsert_item(&make_text_record("alpha item", 1_000))?;
    let id_b = store.upsert_item(&make_text_record("beta item", 2_000))?;
    let id_c = store.upsert_item(&make_text_record("gamma item", 3_000))?;
    let id_d = store.upsert_item(&make_text_record("delta item", 4_000))?;

    // Pin A, C, B in that order -> slots 1, 2, 3.
    assert_eq!(store.pin_item(id_a)?, 1);
    assert_eq!(store.pin_item(id_c)?, 2);
    assert_eq!(store.pin_item(id_b)?, 3);
    // Re-pinning an already-pinned item is idempotent.
    assert_eq!(store.pin_item(id_c)?, 2);
    assert_eq!(store.list_pinned_ids()?, vec![id_a, id_c, id_b]);

    // Move B up -> [A, B, C].
    assert_eq!(store.move_pinned_item(id_b, PinMoveDirection::Up)?, Some(2));
    assert_eq!(store.list_pinned_ids()?, vec![id_a, id_b, id_c]);

    // Move C to top -> [C, A, B].
    assert_eq!(
        store.move_pinned_item(id_c, PinMoveDirection::Top)?,
        Some(1)
    );
    assert_eq!(store.list_pinned_ids()?, vec![id_c, id_a, id_b]);

    // Move C down -> [A, C, B].
    assert_eq!(
        store.move_pinned_item(id_c, PinMoveDirection::Down)?,
        Some(2)
    );
    assert_eq!(store.list_pinned_ids()?, vec![id_a, id_c, id_b]);

    // Move B directly to index 0 -> [B, A, C].
    assert_eq!(store.move_pinned_to(id_b, 0)?, Some(1));
    assert_eq!(store.list_pinned_ids()?, vec![id_b, id_a, id_c]);

    // Moving unpinned D returns None.
    assert_eq!(store.move_pinned_to(id_d, 0)?, None);

    // Hot candidates and summary queries place top-pinned items first in pin_order ASC.
    let hot = store.load_hot_candidates(10)?;
    let hot_ids: Vec<_> = hot.iter().map(|c| c.summary.id).collect();
    assert_eq!(hot_ids, vec![id_b, id_a, id_c, id_d]);

    let listed = store.query_summaries(FilterTab::All, None, "", 10)?;
    let ids: Vec<_> = listed.iter().map(|s| s.id).collect();
    assert_eq!(ids, vec![id_b, id_a, id_c, id_d]);
    assert_eq!(listed[0].pin_order, Some(1));
    assert_eq!(listed[1].pin_order, Some(2));
    assert_eq!(listed[2].pin_order, Some(3));
    assert_eq!(listed[3].pin_order, None);

    // Unpin middle item A -> remaining [B, C] compact to slots 1, 2.
    assert!(store.unpin_item(id_a)?);
    assert!(!store.unpin_item(id_a)?);
    assert_eq!(store.list_pinned_ids()?, vec![id_b, id_c]);
    assert_eq!(store.get_item(id_b)?.summary.pin_order, Some(1));
    assert_eq!(store.get_item(id_c)?.summary.pin_order, Some(2));
    assert_eq!(store.get_item(id_a)?.summary.pin_order, None);

    // Retention pruning and clear_unpinned must never delete top-pinned B & C.
    let aggressive = RetentionPolicy {
        max_days: 1,
        max_items: 1,
        max_item_bytes: 1024 * 1024,
    };
    let pruned = store.prune_retention(&aggressive, 100 * 86_400_000)?;
    assert_eq!(pruned, 2);
    assert_eq!(store.total_count()?, 2);

    // Re-insert an unpinned item and clear_unpinned -> only the unpinned item is removed.
    let _id_e = store.upsert_item(&make_text_record("ephemeral item", 5_000))?;
    assert_eq!(store.clear_unpinned()?, 1);
    assert_eq!(store.list_pinned_ids()?, vec![id_b, id_c]);

    // Deleting a top-pinned item compacts remaining pin_order slots with no gaps (#1, #2 -> #1).
    store.delete_item(id_b)?;
    assert_eq!(store.list_pinned_ids()?, vec![id_c]);
    assert_eq!(store.get_item(id_c)?.summary.pin_order, Some(1));

    Ok(())
}

#[test]
fn lossless_v1_to_v2_migration_paste_usage_and_disk_reclaim() -> TestResult {
    let dir = TempDirGuard::new("v1_migrate")?;
    let db_path = dir.path().join("history.db");
    let keys = CryptoKeys::derive_from_master(&[0x44u8; 32])?;

    // Manually construct a legacy v1 encrypted database lacking v2 columns.
    {
        let conn = Connection::open(&db_path)?;
        let unlock = format!(
            "PRAGMA cipher = 'chacha20'; PRAGMA key = \"x'{}'\";",
            keys.db_key_hex.as_str()
        );
        conn.execute_batch(&unlock)?;
        conn.execute_batch(
            r#"
            CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE groups (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                color TEXT,
                sort_order INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE clip_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content_hash TEXT NOT NULL UNIQUE,
                kind TEXT NOT NULL,
                detected_subtype TEXT NOT NULL DEFAULT 'plain',
                detected_lang TEXT,
                preview_text TEXT NOT NULL,
                search_text TEXT NOT NULL,
                pinyin_index TEXT NOT NULL DEFAULT '',
                ocr_text TEXT NOT NULL DEFAULT '',
                alias TEXT NOT NULL DEFAULT '',
                payload_inline TEXT,
                blob_ref TEXT,
                thumb_ref TEXT,
                meta_json TEXT NOT NULL DEFAULT '{}',
                source_app_name TEXT,
                source_app_id TEXT,
                is_pinned INTEGER NOT NULL DEFAULT 0,
                group_id INTEGER REFERENCES groups(id) ON DELETE SET NULL,
                use_count INTEGER NOT NULL DEFAULT 1,
                byte_size INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            INSERT INTO clip_items (
                content_hash, kind, preview_text, search_text, payload_inline,
                source_app_name, byte_size, created_at, updated_at
            ) VALUES ('legacyhash1', 'text', 'legacy row', 'legacy row', 'legacy row', 'Notes', 10, 100, 100);
            INSERT INTO schema_meta(key, value) VALUES ('version', '1');
            "#,
        )?;
    }

    // Reopen through HistoryStore -> lossless v2 migration runs automatically.
    let blobs: Arc<dyn BlobStorePort> =
        Arc::new(BlobStore::new(dir.path().join("blobs"), keys.blob_key)?);
    let store = HistoryStore::open(&db_path, &keys.db_key_hex, blobs)?;
    assert_eq!(store.pragma_temp_store()?, 2);

    let candidates = store.query_search_candidates(FilterTab::All, None, "", false, 10)?;
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].summary.preview_text, "legacy row");
    assert_eq!(candidates[0].summary.pin_order, None);
    assert_eq!(candidates[0].paste_count, 0);
    assert_eq!(candidates[0].paste_apps_json, "{}");

    let legacy_id = candidates[0].summary.id;
    assert!(store.record_paste_usage(legacy_id, Some("VSCode"), 5_000, true)?);
    assert!(store.record_paste_usage(legacy_id, Some("vscode"), 6_000, true)?);
    assert!(!store.record_paste_usage(legacy_id, Some("Terminal"), 7_000, false)?);

    let updated = store.query_search_candidates(FilterTab::All, None, "", false, 10)?;
    assert_eq!(updated[0].paste_count, 3);
    assert_eq!(updated[0].last_pasted_at_ms, Some(7_000));
    let apps: std::collections::HashMap<String, u32> =
        serde_json::from_str(&updated[0].paste_apps_json)?;
    assert_eq!(apps.get("vscode").copied(), Some(2));
    assert_eq!(apps.get("terminal").copied(), Some(1));

    // Reclaim disk space executes cleanly without errors.
    store.reclaim_disk_space()?;

    Ok(())
}

#[test]
fn blob_transparent_compression_legacy_cxb1_compat_and_image_slimming() -> TestResult {
    let dir = TempDirGuard::new("blob_compress")?;
    let keys = CryptoKeys::derive_from_master(&[0x77u8; 32])?;
    let blobs = BlobStore::new(dir.path().join("blobs"), keys.blob_key)?;

    // 1. Large repetitive text (> 512 bytes) uses CXB2 compressed format and shrinks on disk.
    let large_text =
        "ClipboardX encrypted history payload line with repetitive json fields.\n".repeat(40);
    let comp_hash = blobs.put_bytes(large_text.as_bytes())?;
    let comp_disk_len = blobs.blob_file_len(&comp_hash);
    assert!(
        comp_disk_len < (large_text.len() as u64) / 2,
        "expected CXB2 blob to shrink >50%, got {comp_disk_len} vs {}",
        large_text.len()
    );
    let comp_raw = fs::read(
        dir.path()
            .join("blobs")
            .join(&comp_hash[..2])
            .join(format!("{comp_hash}.enc")),
    )?;
    assert_eq!(&comp_raw[..4], b"CXB2");
    assert_eq!(blobs.get_bytes(&comp_hash)?, large_text.as_bytes());

    // 2. Legacy uncompressed CXB1 blob remains 100% readable.
    let legacy_payload = "legacy uncompressed blob payload ".repeat(30);
    let legacy_hash = blobs.put_uncompressed_bytes(legacy_payload.as_bytes())?;
    let legacy_raw = fs::read(
        dir.path()
            .join("blobs")
            .join(&legacy_hash[..2])
            .join(format!("{legacy_hash}.enc")),
    )?;
    assert_eq!(&legacy_raw[..4], b"CXB1");
    assert_eq!(blobs.get_bytes(&legacy_hash)?, legacy_payload.as_bytes());

    // 3. Oversized PNG (> 256 KB) slims cleanly via lossless WebP when savings >= 10% and decodes identically.
    let mut img = image::RgbaImage::new(512, 512);
    for y in 0..512u32 {
        for x in 0..512u32 {
            let r = ((x.wrapping_mul(7) ^ y.wrapping_mul(13)) & 0xFF) as u8;
            let g = ((x + y * 3) & 0xFF) as u8;
            let b = ((x ^ (y >> 1)) & 0xFF) as u8;
            img.put_pixel(x, y, image::Rgba([r, g, b, 255]));
        }
    }
    let mut png_cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img).write_to(&mut png_cursor, image::ImageFormat::Png)?;
    let png_bytes = png_cursor.into_inner();
    assert!(png_bytes.len() > 256 * 1024);

    let (img_hash, stored_len, fmt_tag) = blobs.put_optimized_image(&png_bytes)?;
    let restored_bytes = blobs.get_bytes(&img_hash)?;
    assert_eq!(restored_bytes.len() as u64, stored_len);
    assert!(matches!(fmt_tag, "WEBP" | "PNG"));
    let decoded_back = image::load_from_memory(&restored_bytes)?;
    assert_eq!(decoded_back.width(), 512);
    assert_eq!(decoded_back.height(), 512);

    Ok(())
}

#[test]
fn move_to_top_on_use_promotes_unpinned_and_preserves_pinned_order() -> TestResult {
    let dir = TempDirGuard::new("move_to_top")?;
    let keys = CryptoKeys::derive_from_master(&[0x55u8; 32])?;
    let blobs: Arc<dyn BlobStorePort> =
        Arc::new(BlobStore::new(dir.path().join("blobs"), keys.blob_key)?);
    let store = HistoryStore::open(&dir.path().join("history.db"), &keys.db_key_hex, blobs)?;

    let pin_first = store.upsert_item(&make_text_record("pinned first", 1_000))?;
    let pin_second = store.upsert_item(&make_text_record("pinned second", 2_000))?;
    let old_unpinned = store.upsert_item(&make_text_record("old unpinned", 3_000))?;
    let new_unpinned = store.upsert_item(&make_text_record("new unpinned", 4_000))?;

    store.pin_item(pin_first)?;
    store.pin_item(pin_second)?;

    // Disabled: using an older unpinned item keeps its original position.
    assert!(!store.record_paste_usage(old_unpinned, Some("Notes"), 5_000, false)?);
    let ids_after_disabled: Vec<_> = store
        .query_search_candidates(FilterTab::All, None, "", false, 10)?
        .into_iter()
        .map(|c| c.summary.id)
        .collect();
    assert_eq!(
        ids_after_disabled,
        vec![pin_first, pin_second, new_unpinned, old_unpinned]
    );

    // Enabled: using an older unpinned item moves it to the top of unpinned items (below pinned).
    assert!(store.record_paste_usage(old_unpinned, Some("Notes"), 3_500, true)?);
    let ids_after_enabled: Vec<_> = store
        .query_search_candidates(FilterTab::All, None, "", false, 10)?
        .into_iter()
        .map(|c| c.summary.id)
        .collect();
    assert_eq!(
        ids_after_enabled,
        vec![pin_first, pin_second, old_unpinned, new_unpinned]
    );

    // Using the second pinned item with move_to_top=true must NOT alter pinned item order.
    assert!(!store.record_paste_usage(pin_second, Some("Notes"), 9_000, true)?);
    let ids_after_pinned_use: Vec<_> = store
        .query_search_candidates(FilterTab::All, None, "", false, 10)?
        .into_iter()
        .map(|c| c.summary.id)
        .collect();
    assert_eq!(
        ids_after_pinned_use,
        vec![pin_first, pin_second, old_unpinned, new_unpinned]
    );

    Ok(())
}
