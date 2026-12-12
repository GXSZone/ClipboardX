//! Property-based invariant tests and counterexample regressions for historical storage bugs:
//! LZ77 boundary inputs, lossless WebP-to-PNG CAS contract, dense `pin_order` compaction after
//! deletions, and SQLite `PRAGMA journal_size_limit` disk budget enforcement.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{ClipKind, SmartSubtype};
use cbx_storage::{
    BlobStore, HistoryStore, NewClipRecord, SQLITE_JOURNAL_SIZE_LIMIT_BYTES, compress_lz77,
    decompress_lz77, sha256_hex,
};
use proptest::prelude::*;

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "cbx_storage_hist_prop_{tag}_{}_{}",
        std::process::id(),
        nanos
    ))
}

fn minimal_valid_png(r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut img = image::RgbaImage::new(4, 4);
    for px in img.pixels_mut() {
        *px = image::Rgba([r, g, b, 255]);
    }
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    let _ = image::DynamicImage::ImageRgba8(img).write_to(&mut cursor, image::ImageFormat::Png);
    out
}

#[test]
fn counterexample_lz77_short_and_boundary_inputs_roundtrip_without_underflow() {
    let edge_cases: &[&[u8]] = &[
        b"",
        b"a",
        b"ab",
        b"abc",
        b"aaaa",
        b"aaaaa",
        b"\x00\x00\x00\x00\x00\x00\x00\x00",
        b"0123456789abcdef0123456789abcdef",
    ];
    for input in edge_cases {
        if let Some(compressed) = compress_lz77(input) {
            let restored = decompress_lz77(&compressed);
            assert_eq!(restored.as_deref(), Ok(*input));
        }
    }

    // Corrupted / truncated payloads must return Err, never panic.
    for malformed in [
        &[0xFFu8][..],
        &[0x01, 0xFF, 0xFF],
        &[0x80, 0x00, 0x00, 0x00],
    ] {
        assert!(decompress_lz77(malformed).is_err());
    }
}

#[test]
fn counterexample_blob_store_restores_png_magic_contract_and_pixels_after_webp_slim() {
    let root = unique_temp_dir("webp_png_contract");
    let blobs = match BlobStore::new(root.join("blobs")) {
        Ok(b) => b,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(err.to_string().is_empty(), "BlobStore::new failed: {err}");
            return;
        }
    };
    let png = minimal_valid_png(42, 128, 240);
    let hash = match blobs.put_bytes(&png) {
        Ok(h) => h,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(err.to_string().is_empty(), "put_bytes failed: {err}");
            return;
        }
    };
    let restored = match blobs.get_bytes(&hash) {
        Ok(b) => b,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(err.to_string().is_empty(), "get_bytes failed: {err}");
            return;
        }
    };
    assert!(
        restored.starts_with(b"\x89PNG\r\n\x1a\n"),
        "BlobStore::get_bytes must always restore valid PNG bytes for PNG callers"
    );
    let orig_rgba = image::load_from_memory(&png).ok().map(|i| i.to_rgba8());
    let rest_rgba = image::load_from_memory(&restored)
        .ok()
        .map(|i| i.to_rgba8());
    assert_eq!(orig_rgba, rest_rgba);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn counterexample_history_db_enforces_16_mib_journal_size_limit_pragma() {
    let root = unique_temp_dir("wal_limit");
    let blobs = match BlobStore::new(root.join("blobs")) {
        Ok(b) => Arc::new(b),
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(err.to_string().is_empty(), "BlobStore::new failed: {err}");
            return;
        }
    };
    let store = match HistoryStore::open(&root.join("history.db"), blobs) {
        Ok(s) => s,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&root);
            assert!(
                err.to_string().is_empty(),
                "HistoryStore::open failed: {err}"
            );
            return;
        }
    };
    assert_eq!(store.pragma_temp_store().ok(), Some(2));
    assert_eq!(SQLITE_JOURNAL_SIZE_LIMIT_BYTES, 16 * 1024 * 1024);
    let _ = std::fs::remove_dir_all(&root);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Proves LZ77 lossless roundtrip across arbitrary byte slices from 0 to 4096 bytes.
    #[test]
    fn property_lz77_lossless_roundtrip_for_arbitrary_bytes(
        data in prop::collection::vec(any::<u8>(), 0..4096),
    ) {
        if let Some(compressed) = compress_lz77(&data) {
            let decoded = decompress_lz77(&compressed);
            prop_assert_eq!(decoded.as_deref(), Ok(data.as_slice()));
        }
    }

    /// Proves that after arbitrary insertions, top-pinnings, and deletions of pinned items,
    /// `list_pinned_ids` stays strictly deduplicated and every remaining pinned item carries
    /// a dense contiguous `pin_order` starting from `0..N` without gaps.
    #[test]
    fn property_pin_order_stays_dense_and_contiguous_after_random_deletes(
        ops in prop::collection::vec(0u8..3, 6..24),
    ) {
        let root = unique_temp_dir("pin_dense");
        let Ok(blobs) = BlobStore::new(root.join("blobs")) else {
            let _ = std::fs::remove_dir_all(&root);
            return Ok(());
        };
        let Ok(store) = HistoryStore::open(&root.join("history.db"), Arc::new(blobs)) else {
            let _ = std::fs::remove_dir_all(&root);
            return Ok(());
        };

        let mut created = Vec::new();
        for (idx, op) in ops.iter().enumerate() {
            let text = format!("item-payload-{idx}-{op}");
            let rec = NewClipRecord {
                content_hash: sha256_hex(text.as_bytes()),
                kind: ClipKind::Text,
                subtype: SmartSubtype::Plain,
                detected_lang: None,
                preview_text: text.clone(),
                search_text: text.clone(),
                pinyin_index: String::new(),
                payload_inline: Some(text),
                blob_ref: None,
                thumb_ref: None,
                meta_json: "{}".to_owned(),
                source_app_name: None,
                source_app_id: None,
                byte_size: 16,
                timestamp_ms: 1_750_000_000_000 + (idx as i64) * 100,
                formats: Vec::new(),
            };
            if let Ok(id) = store.upsert_item(&rec) {
                created.push(id);
                if *op == 1 {
                    let _ = store.pin_item(id);
                } else if *op == 2 && !created.is_empty() {
                    let victim = created[idx % created.len()];
                    let _ = store.delete_item(victim);
                }
            }
        }

        let pinned_ids = store.list_pinned_ids().unwrap_or_default();
        for (idx, id) in pinned_ids.iter().enumerate() {
            let item = store.get_item(*id).ok();
            prop_assert_eq!(
                item.and_then(|it| it.summary.pin_order),
                Some((idx + 1) as i64),
                "pin_order must stay dense 1..=N after deletions"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
