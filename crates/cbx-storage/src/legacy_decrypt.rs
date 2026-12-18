//! One-time crash-safe shadow decryption migration from legacy `v0.7.x` encrypted `history.db`
//! (`sqlite3mc` ChaCha20) and `.enc` blobs to standard plaintext SQLite 3 (`"SQLite format 3\0"`).

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cbx_model::StorageError;
use rusqlite::{Connection, params};
use zeroize::Zeroizing;

use crate::crypto::{BlobStore, CryptoKeys};
use crate::migrations::migrate_history_db;

const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Standard 16-byte file magic header at offset 0 of every unencrypted SQLite 3 database file.
pub const SQLITE3_PLAINTEXT_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// Returns `true` when `db_path` does not exist yet, is empty (0 bytes), or starts with the
/// standard 16-byte `"SQLite format 3\0"` plaintext SQLite 3 header.
///
/// Returns `false` when `db_path` contains a non-empty file without the plaintext SQLite 3 header
/// (indicating a legacy `v0.7.x` encrypted `sqlite3mc` database requiring one-time migration).
pub fn is_plaintext_or_new_sqlite_file(db_path: &Path) -> Result<bool, StorageError> {
    let meta = match fs::metadata(db_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(err) => {
            return Err(StorageError::Database(format!(
                "inspect history.db metadata failed: {err}"
            )));
        }
    };

    if meta.len() == 0 {
        return Ok(true);
    }
    if meta.len() < SQLITE3_PLAINTEXT_HEADER.len() as u64 {
        return Ok(false);
    }

    let mut file = File::open(db_path).map_err(|err| {
        StorageError::Database(format!("open history.db header for probe failed: {err}"))
    })?;
    let mut header = [0u8; 16];
    file.read_exact(&mut header).map_err(|err| {
        StorageError::Database(format!("read history.db 16-byte header failed: {err}"))
    })?;
    Ok(&header == SQLITE3_PLAINTEXT_HEADER)
}

/// Performs a crash-safe, rollback-protected one-time shadow decryption migration from a legacy
/// `v0.7.x` encrypted `history.db` and `blobs/*.enc` directory into a standard plaintext SQLite 3
/// `history.db` and `blobs/*.blob` store.
pub fn migrate_legacy_history_db_to_plaintext(
    db_path: &Path,
    blobs: &BlobStore,
    legacy_keys: &CryptoKeys,
) -> Result<(), StorageError> {
    let legacy_conn = open_legacy_encrypted_history_conn(db_path, &legacy_keys.db_key_hex)?;
    let _ = legacy_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    migrate_history_db(&legacy_conn)?;

    // Stage all legacy `.enc` blobs into verified `.blob` files without deleting `.enc` yet.
    blobs.stage_legacy_encrypted_blobs_to_plaintext(&legacy_keys.blob_key)?;

    let legacy_groups_count: i64 = legacy_conn
        .query_row("SELECT count(*) FROM groups", [], |r| r.get(0))
        .map_err(|err| StorageError::Database(format!("count legacy groups failed: {err}")))?;
    let legacy_items_count: i64 = legacy_conn
        .query_row("SELECT count(*) FROM clip_items", [], |r| r.get(0))
        .map_err(|err| StorageError::Database(format!("count legacy clip_items failed: {err}")))?;

    let shadow_path = sidecar_path(db_path, ".plaintext-shadow.tmp");
    remove_sqlite_file_and_sidecars(&shadow_path);

    let export_res = build_verified_plaintext_shadow_db(
        &legacy_conn,
        &shadow_path,
        blobs,
        legacy_groups_count,
        legacy_items_count,
    );
    if let Err(err) = export_res {
        remove_sqlite_file_and_sidecars(&shadow_path);
        return Err(err);
    }

    // Close both SQLite connections explicitly before renaming files (required on Windows).
    legacy_conn.close().map_err(|(_, err)| {
        remove_sqlite_file_and_sidecars(&shadow_path);
        StorageError::Database(format!("close legacy encrypted history.db failed: {err}"))
    })?;

    if !is_strict_non_empty_plaintext_sqlite_file(&shadow_path)? {
        remove_sqlite_file_and_sidecars(&shadow_path);
        return Err(StorageError::Database(
            "shadow plaintext history.db failed 16-byte SQLite3 magic verification".to_owned(),
        ));
    }

    let backup_path = sidecar_path(db_path, ".v07-encrypted.bak");
    let _ = fs::remove_file(&backup_path);

    fs::rename(db_path, &backup_path).map_err(|err| {
        remove_sqlite_file_and_sidecars(&shadow_path);
        StorageError::Database(format!(
            "stage legacy encrypted history.db backup before swap failed: {err}"
        ))
    })?;

    let wal_path = sidecar_path(db_path, "-wal");
    let shm_path = sidecar_path(db_path, "-shm");
    let _ = fs::remove_file(&wal_path);
    let _ = fs::remove_file(&shm_path);

    if let Err(err) = fs::rename(&shadow_path, db_path) {
        let _ = fs::rename(&backup_path, db_path);
        remove_sqlite_file_and_sidecars(&shadow_path);
        return Err(StorageError::Database(format!(
            "promote shadow plaintext history.db into place failed: {err}"
        )));
    }

    let _ = fs::remove_file(&backup_path);
    blobs.cleanup_migrated_legacy_enc_files();
    Ok(())
}

/// Creates and initializes a byte-authentic legacy `v0.7.x` `sqlite3mc` ChaCha20 encrypted
/// `history.db` connection for cross-version migration fixtures and regression tests.
pub fn create_legacy_encrypted_history_fixture(
    db_path: &Path,
    db_key_hex: &str,
) -> Result<Connection, StorageError> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| StorageError::Database(format!("create fixture db dir: {err}")))?;
    }
    let conn = open_legacy_encrypted_history_conn(db_path, db_key_hex)?;
    migrate_history_db(&conn)?;
    Ok(conn)
}

fn open_legacy_encrypted_history_conn(
    db_path: &Path,
    db_key_hex: &str,
) -> Result<Connection, StorageError> {
    let conn = Connection::open(db_path)
        .map_err(|err| StorageError::Database(format!("open legacy history.db failed: {err}")))?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|err| {
            StorageError::Database(format!("set legacy history.db busy_timeout failed: {err}"))
        })?;
    let pragma_sql = Zeroizing::new(format!(
        "PRAGMA cipher = 'chacha20'; PRAGMA key = \"x'{db_key_hex}'\"; PRAGMA busy_timeout = {SQLITE_BUSY_TIMEOUT_MS}; PRAGMA temp_store = MEMORY;"
    ));
    conn.execute_batch(&pragma_sql).map_err(|err| {
        StorageError::Crypto(format!("unlock legacy encrypted history.db failed: {err}"))
    })?;
    let _: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
        .map_err(|err| {
            StorageError::Crypto(format!(
                "verify legacy encrypted history.db key failed: {err}"
            ))
        })?;
    Ok(conn)
}

fn build_verified_plaintext_shadow_db(
    legacy_conn: &Connection,
    shadow_path: &Path,
    blobs: &BlobStore,
    expected_groups: i64,
    expected_items: i64,
) -> Result<(), StorageError> {
    let mut shadow_conn = Connection::open(shadow_path).map_err(|err| {
        StorageError::Database(format!("create plaintext shadow history.db failed: {err}"))
    })?;
    shadow_conn
        .execute_batch(
            "PRAGMA journal_mode = DELETE;
             PRAGMA synchronous = FULL;
             PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA foreign_keys = OFF;
             PRAGMA temp_store = MEMORY;",
        )
        .map_err(|err| {
            StorageError::Database(format!("configure plaintext shadow pragmas failed: {err}"))
        })?;

    migrate_history_db(&shadow_conn)?;

    {
        let tx = shadow_conn.transaction().map_err(|err| {
            StorageError::Database(format!("begin shadow export transaction failed: {err}"))
        })?;

        {
            let mut sel_groups = legacy_conn
                .prepare(
                    "SELECT id, name, color, sort_order, created_at
                     FROM groups
                     ORDER BY id ASC",
                )
                .map_err(|err| {
                    StorageError::Database(format!("prepare legacy groups export: {err}"))
                })?;
            let mut ins_group = tx
                .prepare(
                    "INSERT INTO groups (id, name, color, sort_order, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(|err| {
                    StorageError::Database(format!("prepare shadow groups insert: {err}"))
                })?;

            let mut rows = sel_groups.query([]).map_err(|err| {
                StorageError::Database(format!("query legacy groups failed: {err}"))
            })?;
            while let Some(row) = rows
                .next()
                .map_err(|err| StorageError::Database(format!("step legacy group row: {err}")))?
            {
                let id: i64 = row
                    .get(0)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let name: String = row
                    .get(1)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let color: Option<String> = row
                    .get(2)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let sort_order: i64 = row
                    .get(3)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let created_at: i64 = row
                    .get(4)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                ins_group
                    .execute(params![id, name, color, sort_order, created_at])
                    .map_err(|err| {
                        StorageError::Database(format!("insert shadow group {id} failed: {err}"))
                    })?;
            }
        }

        {
            let mut sel_items = legacy_conn
                .prepare(
                    "SELECT id, content_hash, kind, detected_subtype, detected_lang,
                            preview_text, search_text, pinyin_index, ocr_text, alias,
                            payload_inline, blob_ref, thumb_ref, meta_json,
                            source_app_name, source_app_id, is_pinned, group_id,
                            use_count, byte_size, created_at, updated_at,
                            pin_order, paste_count, last_pasted_at, paste_apps_json
                     FROM clip_items
                     ORDER BY id ASC",
                )
                .map_err(|err| {
                    StorageError::Database(format!("prepare legacy clip_items export: {err}"))
                })?;
            let mut ins_item = tx
                .prepare(
                    "INSERT INTO clip_items (
                        id, content_hash, kind, detected_subtype, detected_lang,
                        preview_text, search_text, pinyin_index, ocr_text, alias,
                        payload_inline, blob_ref, thumb_ref, meta_json,
                        source_app_name, source_app_id, is_pinned, group_id,
                        use_count, byte_size, created_at, updated_at,
                        pin_order, paste_count, last_pasted_at, paste_apps_json
                     ) VALUES (
                        ?1, ?2, ?3, ?4, ?5,
                        ?6, ?7, ?8, ?9, ?10,
                        ?11, ?12, ?13, ?14,
                        ?15, ?16, ?17, ?18,
                        ?19, ?20, ?21, ?22,
                        ?23, ?24, ?25, ?26
                     )",
                )
                .map_err(|err| {
                    StorageError::Database(format!("prepare shadow clip_items insert: {err}"))
                })?;

            let mut rows = sel_items.query([]).map_err(|err| {
                StorageError::Database(format!("query legacy clip_items failed: {err}"))
            })?;
            while let Some(row) = rows
                .next()
                .map_err(|err| StorageError::Database(format!("step legacy clip row: {err}")))?
            {
                let id: i64 = row
                    .get(0)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let content_hash: String = row
                    .get(1)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let kind: String = row
                    .get(2)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let detected_subtype: String = row
                    .get(3)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let detected_lang: Option<String> = row
                    .get(4)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let preview_text: String = row
                    .get(5)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let search_text: String = row
                    .get(6)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let pinyin_index: String = row
                    .get(7)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let ocr_text: String = row
                    .get(8)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let alias: String = row
                    .get(9)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let payload_inline: Option<String> = row
                    .get(10)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let blob_ref: Option<String> = row
                    .get(11)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let thumb_ref: Option<String> = row
                    .get(12)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let meta_json: String = row
                    .get(13)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let source_app_name: Option<String> = row
                    .get(14)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let source_app_id: Option<String> = row
                    .get(15)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let is_favorite: i64 = row
                    .get(16)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let group_id: Option<i64> = row
                    .get(17)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let use_count: i64 = row
                    .get(18)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let byte_size: i64 = row
                    .get(19)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let created_at: i64 = row
                    .get(20)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let updated_at: i64 = row
                    .get(21)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let pin_order: Option<i64> = row
                    .get(22)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let paste_count: i64 = row
                    .get(23)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let last_pasted_at: Option<i64> = row
                    .get(24)
                    .map_err(|e| StorageError::Database(e.to_string()))?;
                let paste_apps_json: String = row
                    .get(25)
                    .map_err(|e| StorageError::Database(e.to_string()))?;

                for referenced_hash in [blob_ref.as_deref(), thumb_ref.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    blobs.get_bytes(referenced_hash).map_err(|err| {
                        StorageError::BlobIo(format!(
                            "verify migrated blob `{referenced_hash}` for clip {id} failed: {err}"
                        ))
                    })?;
                }

                ins_item
                    .execute(params![
                        id,
                        content_hash,
                        kind,
                        detected_subtype,
                        detected_lang,
                        preview_text,
                        search_text,
                        pinyin_index,
                        ocr_text,
                        alias,
                        payload_inline,
                        blob_ref,
                        thumb_ref,
                        meta_json,
                        source_app_name,
                        source_app_id,
                        is_favorite,
                        group_id,
                        use_count,
                        byte_size,
                        created_at,
                        updated_at,
                        pin_order,
                        paste_count,
                        last_pasted_at,
                        paste_apps_json,
                    ])
                    .map_err(|err| {
                        StorageError::Database(format!("insert shadow clip {id} failed: {err}"))
                    })?;
            }
        }

        tx.commit().map_err(|err| {
            StorageError::Database(format!("commit shadow export transaction failed: {err}"))
        })?;
    }

    shadow_conn
        .execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|err| StorageError::Database(format!("enable shadow foreign_keys: {err}")))?;

    // Run idempotent schema migration again after copying legacy rows so deterministic `sync_uuid`,
    // `hlc_clock`, canonical `item_formats`, and `favorite_locks` are populated immediately inside
    // the verified shadow database prior to file promotion.
    migrate_history_db(&shadow_conn)?;

    let shadow_groups: i64 = shadow_conn
        .query_row("SELECT count(*) FROM groups", [], |r| r.get(0))
        .map_err(|err| StorageError::Database(format!("count shadow groups failed: {err}")))?;
    let shadow_items: i64 = shadow_conn
        .query_row("SELECT count(*) FROM clip_items", [], |r| r.get(0))
        .map_err(|err| StorageError::Database(format!("count shadow clip_items failed: {err}")))?;
    let shadow_fts: i64 = shadow_conn
        .query_row("SELECT count(*) FROM clip_items_fts", [], |r| r.get(0))
        .map_err(|err| StorageError::Database(format!("count shadow fts failed: {err}")))?;

    if shadow_groups != expected_groups
        || shadow_items != expected_items
        || shadow_fts != expected_items
    {
        return Err(StorageError::Database(format!(
            "shadow migration row count mismatch: groups={shadow_groups}/{expected_groups}, items={shadow_items}/{expected_items}, fts={shadow_fts}/{expected_items}"
        )));
    }

    let integrity: String = shadow_conn
        .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
        .map_err(|err| StorageError::Database(format!("shadow integrity_check failed: {err}")))?;
    if !integrity.eq_ignore_ascii_case("ok") {
        return Err(StorageError::Database(format!(
            "shadow plaintext database failed integrity_check: {integrity}"
        )));
    }

    shadow_conn.close().map_err(|(_, err)| {
        StorageError::Database(format!("close shadow plaintext history.db failed: {err}"))
    })?;

    Ok(())
}

fn is_strict_non_empty_plaintext_sqlite_file(db_path: &Path) -> Result<bool, StorageError> {
    let mut file = File::open(db_path).map_err(|err| {
        StorageError::Database(format!("open shadow history.db for header verify: {err}"))
    })?;
    let mut header = [0u8; 16];
    if file.read_exact(&mut header).is_err() {
        return Ok(false);
    }
    Ok(&header == SQLITE3_PLAINTEXT_HEADER)
}

fn sidecar_path(base: &Path, suffix: &str) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn remove_sqlite_file_and_sidecars(path: &Path) {
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(sidecar_path(path, "-wal"));
    let _ = fs::remove_file(sidecar_path(path, "-shm"));
}
