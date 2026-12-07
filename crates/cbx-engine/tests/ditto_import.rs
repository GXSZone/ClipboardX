//! Integration test verifying Ditto SQLite import of groups, text, rich text, DIB/PNG images,
//! favorites, aliases, and idempotent SHA-256 deduplication.

use std::fs;
use std::io::Cursor;
use std::sync::Arc;

use cbx_engine::{ClipboardService, import_ditto_database};
use cbx_model::{ClipKind, FilterTab};
use cbx_storage_blob::BlobStore;
use cbx_storage_sqlite::HistoryStore;
use image::{ImageFormat, Rgba, RgbaImage};
use rusqlite::{Connection, params};
use zeroize::Zeroizing;

fn encode_utf16le_nul(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((s.len() + 1) * 2);
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn make_sample_bmp_dib() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut img = RgbaImage::new(4, 4);
    for p in img.pixels_mut() {
        *p = Rgba([34, 197, 94, 255]);
    }
    let mut bmp_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut bmp_bytes), ImageFormat::Bmp)?;
    // Strip the 14-byte BITMAPFILEHEADER so only the raw CF_DIB payload remains.
    Ok(bmp_bytes[14..].to_vec())
}

fn make_sample_png() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut img = RgbaImage::new(6, 4);
    for p in img.pixels_mut() {
        *p = Rgba([59, 130, 246, 255]);
    }
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;
    Ok(png_bytes)
}

#[test]
fn imports_ditto_groups_text_richtext_images_favorites_and_deduplicates_idempotently()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!(
        "cbx_ditto_test_{}_{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;

    // 1. Create a realistic Ditto.db fixture with Main and Data tables.
    let ditto_path = dir.join("Ditto.db");
    {
        let conn = Connection::open(&ditto_path)?;
        conn.execute_batch(
            "CREATE TABLE Main (
                lID INTEGER PRIMARY KEY,
                lDate INTEGER,
                mText TEXT,
                lShortCut INTEGER,
                lDontAutoDelete INTEGER,
                bIsGroup INTEGER,
                lParentID INTEGER,
                QuickPasteText TEXT,
                stickyClipOrder REAL,
                stickyClipGroupOrder REAL,
                lastPasteDate INTEGER
            );
            CREATE TABLE Data (
                lID INTEGER PRIMARY KEY AUTOINCREMENT,
                lParentID INTEGER,
                strClipBoardFormat TEXT,
                ooData BLOB
            );",
        )?;

        // Group row (id = 10) with realistic negative REAL stickyClipOrder.
        conn.execute(
            "INSERT INTO Main (lID, lDate, mText, lDontAutoDelete, bIsGroup, lParentID, QuickPasteText, stickyClipOrder, stickyClipGroupOrder, lastPasteDate)
             VALUES (10, 1730000000, 'SQL Snippets', 0, 1, -1, '', -2147483647.0, 0.0, 0)",
            [],
        )?;

        // Clip 1: Unicode text + positive REAL stickyClipOrder favorite + alias + in group 10.
        conn.execute(
            "INSERT INTO Main (lID, lDate, mText, lDontAutoDelete, bIsGroup, lParentID, QuickPasteText, stickyClipOrder, stickyClipGroupOrder, lastPasteDate)
             VALUES (101, 1730000100, 'SELECT * FROM users;', 1, 0, 10, 'prod-users', 12.5, 0.0, 1730000200)",
            [],
        )?;
        conn.execute(
            "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (?1, ?2, ?3)",
            params![
                101i64,
                "CF_UNICODETEXT",
                encode_utf16le_nul("SELECT * FROM users WHERE active = 1;")
            ],
        )?;

        // Clip 2: RichText (Unicode + HTML stored as TEXT to test dynamic SQLite typing).
        conn.execute(
            "INSERT INTO Main (lID, lDate, mText, lDontAutoDelete, bIsGroup, lParentID, QuickPasteText, stickyClipOrder, stickyClipGroupOrder, lastPasteDate)
             VALUES (102, 1730000300, 'Hello Ditto', 0, 0, -1, '', 0.0, 0.0, 0)",
            [],
        )?;
        conn.execute(
            "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (?1, ?2, ?3)",
            params![
                102i64,
                "CF_UNICODETEXT",
                encode_utf16le_nul("Hello Ditto Rich")
            ],
        )?;
        conn.execute(
            "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (?1, ?2, ?3)",
            params![102i64, "HTML Format", "<b>Hello Ditto Rich</b>"],
        )?;

        // Clip 3: CF_DIB image (raw Win32 DIB without 14-byte BMP header).
        let dib = make_sample_bmp_dib()?;
        conn.execute(
            "INSERT INTO Main (lID, lDate, mText, lDontAutoDelete, bIsGroup, lParentID, QuickPasteText, stickyClipOrder, stickyClipGroupOrder, lastPasteDate)
             VALUES (103, 1730000400, '', 0, 0, -1, 'dib-shot', -2147483647.0, 0.0, 0)",
            [],
        )?;
        conn.execute(
            "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (?1, ?2, ?3)",
            params![103i64, "CF_DIB", dib],
        )?;

        // Clip 4: PNG image.
        let png = make_sample_png()?;
        conn.execute(
            "INSERT INTO Main (lID, lDate, mText, lDontAutoDelete, bIsGroup, lParentID, QuickPasteText, stickyClipOrder, stickyClipGroupOrder, lastPasteDate)
             VALUES (104, 1730000500, '', 0, 0, -1, '', 0.0, 0.0, 0)",
            [],
        )?;
        conn.execute(
            "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (?1, ?2, ?3)",
            params![104i64, "PNG", png],
        )?;
    }

    // 2. Import into a fresh encrypted HistoryStore.
    let key_hex = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
    let blobs = BlobStore::new(dir.join("blobs"), Zeroizing::new([0x33; 32]))?;
    let store = HistoryStore::open(&dir.join("history.db"), key_hex, Arc::new(blobs))?;

    let stats1 = import_ditto_database(&store, &ditto_path)?;
    assert_eq!(stats1.groups_created, 1);
    assert_eq!(stats1.imported_items, 4);
    assert_eq!(stats1.skipped_duplicates, 0);

    // 3. Re-importing the same Ditto.db must be idempotent.
    let stats2 = import_ditto_database(&store, &ditto_path)?;
    assert_eq!(stats2.groups_created, 0);
    assert_eq!(stats2.imported_items, 0);
    assert_eq!(stats2.skipped_duplicates, 4);

    // 4. Verify favorites, group mapping, aliases, rich text, and converted images.
    let svc = ClipboardService::new(store);
    let favs = svc.query_summaries(FilterTab::Favorites, None, "", true, 10)?;
    assert_eq!(favs.len(), 1);
    assert_eq!(favs[0].alias, "prod-users");
    assert!(favs[0].group_id.is_some());

    let images = svc.query_summaries(FilterTab::Image, None, "", true, 10)?;
    assert_eq!(images.len(), 2);
    assert!(images.iter().all(|it| it.kind == ClipKind::Image));

    let all_with_favs = svc.query_summaries(FilterTab::All, None, "", false, 20)?;
    assert_eq!(all_with_favs.len(), 4);
    assert!(all_with_favs.iter().any(|it| it.kind == ClipKind::RichText));

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}
