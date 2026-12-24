//! Streaming read-only Ditto SQLite database importer into encrypted [`HistoryStore`].

use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_domain::{ClipboardPayload, ClipboardXError, GroupId};
use cbx_storage::{
    DittoStreamItem, HistoryStore, ImportClipOptions, NewClipRecord, stream_ditto_database,
};

use crate::record_builder::{ClipBuildRequest, build_clip_record};
use cbx_content::isolation_bulkhead::run_isolated_parser;
use cbx_content::text_hygiene::sanitize_preview_text;

/// Summary statistics returned after importing a Ditto SQLite database.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DittoImportStats {
    pub imported_items: usize,
    pub skipped_duplicates: usize,
    pub groups_created: usize,
    pub skipped_unsupported: usize,
}

/// Imports groups, history entries, images, favorites, and aliases from a `Ditto.db` file
/// into ClipboardX's encrypted [`HistoryStore`] idempotently by SHA-256 content hash, streaming
/// payloads per clip so large `Ditto.db` files never exhaust memory.
pub fn import_ditto_database(
    history: &HistoryStore,
    ditto_db_path: &Path,
) -> Result<DittoImportStats, ClipboardXError> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    // 1. Pre-load existing ClipboardX groups for case-insensitive name reconciliation.
    let existing_groups = history.taxonomy().list_groups()?;
    let mut name_to_group: HashMap<String, GroupId> = existing_groups
        .into_iter()
        .map(|g| (g.name.to_lowercase(), g.id))
        .collect();
    let mut ditto_group_map: HashMap<i64, GroupId> = HashMap::new();
    let mut groups_created = 0usize;

    // 2. Stream groups first, then each clip payload one at a time directly into `HistoryStore`.
    let mut imported_items = 0usize;
    let mut skipped_duplicates = 0usize;
    let mut skipped_unsupported = 0usize;

    let stream_skipped =
        stream_ditto_database(ditto_db_path, |item| -> Result<(), ClipboardXError> {
            match item {
                DittoStreamItem::Group(g) => {
                    let key = g.name.to_lowercase();
                    let gid = if let Some(&existing_id) = name_to_group.get(&key) {
                        existing_id
                    } else {
                        let ts = if g.created_at_ms > 0 {
                            g.created_at_ms
                        } else {
                            now_ms
                        };
                        let new_id = history.taxonomy().create_group(&g.name, ts)?;
                        name_to_group.insert(key, new_id);
                        groups_created += 1;
                        new_id
                    };
                    ditto_group_map.insert(g.id, gid);
                }
                DittoStreamItem::Clip(clip) => {
                    let updated_ms = if clip.updated_at_ms > 0 {
                        clip.updated_at_ms
                    } else {
                        now_ms
                    };
                    let created_ms = if clip.created_at_ms > 0 {
                        clip.created_at_ms
                    } else {
                        updated_ms
                    };
                    let mapped_group = clip
                        .parent_group_id
                        .and_then(|old_gid| ditto_group_map.get(&old_gid).copied());

                    let Some(mut record) =
                        build_ditto_clip_record(history, clip.payload, updated_ms)?
                    else {
                        skipped_unsupported += 1;
                        return Ok(());
                    };
                    record.preview_text = sanitize_preview_text(&record.preview_text);

                    let inserted = history.clips().import_item_with_options(
                        &record,
                        &ImportClipOptions {
                            is_favorite: clip.is_favorite,
                            pin_order: None,
                            group_id: mapped_group,
                            alias: &clip.alias,
                            ocr_text: "",
                            derived_text: None,
                            tags: &[],
                            created_at_ms: created_ms,
                        },
                    )?;
                    if inserted {
                        imported_items += 1;
                    } else {
                        skipped_duplicates += 1;
                    }
                }
            }
            Ok(())
        })?;
    skipped_unsupported += stream_skipped;

    Ok(DittoImportStats {
        imported_items,
        skipped_duplicates,
        groups_created,
        skipped_unsupported,
    })
}

/// Decodes a raw Win32 `CF_DIB` byte stream into `(png_bytes, width, height)` inside the
/// panic-catching parser isolation bulkhead.
pub fn convert_dib_to_png_isolated(
    dib: &[u8],
) -> Result<Option<(Vec<u8>, u32, u32)>, ClipboardXError> {
    run_isolated_parser("ditto_dib_to_png", || cbx_storage::convert_dib_to_png(dib))
}

fn build_ditto_clip_record(
    history: &HistoryStore,
    payload: ClipboardPayload,
    timestamp_ms: i64,
) -> Result<Option<NewClipRecord>, ClipboardXError> {
    Ok(build_clip_record(
        history.blobs().as_ref(),
        ClipBuildRequest {
            payload,
            native_formats: Vec::new(),
            source_app_name: Some("Ditto".to_owned()),
            source_app_id: None,
            source_window_title: None,
            timestamp_ms,
            max_item_bytes: None,
            mask_sensitive_title: false,
            optimize_images: false,
        },
    )?
    .map(|built| built.record))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use cbx_domain::{AppConfig, CapturedClipboardEvent, ClipboardPayload};
    use cbx_storage::BlobStore;
    use rusqlite::{Connection, params};

    use super::*;
    use crate::clip_ops::ingest_event;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn temp_ditto_dir(label: &str) -> Result<PathBuf, std::io::Error> {
        let dir = std::env::temp_dir().join(format!(
            "cbx_ditto_unit_{label}_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn ditto_richtext_hash_aligns_with_service_ingest_for_dedup() -> TestResult {
        let dir = temp_ditto_dir("richtext_hash_align")?;
        let blobs = BlobStore::new(dir.join("blobs"))?;
        let store = HistoryStore::open(&dir.join("history.db"), Arc::new(blobs))?;

        let plain = "RichText Dedup Sample";
        let html = "<b>RichText Dedup Sample</b>";
        ingest_event(
            &store,
            CapturedClipboardEvent {
                payload: ClipboardPayload::RichText {
                    plain: plain.to_owned(),
                    html: Some(html.to_owned()),
                    rtf: None,
                },
                native_formats: Vec::new(),
                source_app_name: Some("Browser".to_owned()),
                source_app_id: None,
                source_window_title: None,
                captured_at_ms: 1_000,
            },
            &AppConfig::default(),
        )?;

        let ditto_path = dir.join("Ditto.db");
        {
            let conn = Connection::open(&ditto_path)?;
            conn.execute_batch(
                "CREATE TABLE Main (lID INTEGER PRIMARY KEY, lDate INTEGER, mText TEXT, bIsGroup INTEGER, lParentID INTEGER);
                 CREATE TABLE Data (lID INTEGER PRIMARY KEY AUTOINCREMENT, lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);",
            )?;
            conn.execute(
                "INSERT INTO Main (lID, lDate, mText, bIsGroup, lParentID) VALUES (1, 1730000000, ?1, 0, -1)",
                params![plain],
            )?;
            let mut utf16 = Vec::new();
            for u in plain.encode_utf16() {
                utf16.extend_from_slice(&u.to_le_bytes());
            }
            utf16.extend_from_slice(&0u16.to_le_bytes());
            conn.execute(
                "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (1, 'CF_UNICODETEXT', ?1)",
                params![utf16],
            )?;
            conn.execute(
                "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (1, 'HTML Format', ?1)",
                params![html.as_bytes()],
            )?;
        }

        let stats = import_ditto_database(&store, &ditto_path)?;
        assert_eq!(stats.imported_items, 0);
        assert_eq!(stats.skipped_duplicates, 1);
        assert_eq!(store.clips().total_count()?, 1);

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }
}
