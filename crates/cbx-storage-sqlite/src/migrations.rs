//! Idempotent lossless migrations (v1 -> v2 -> v3) for `history.db` and `vault.db`.

use std::collections::BTreeSet;

use cbx_model::StorageError;
use rusqlite::Connection;

const HISTORY_SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS schema_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS groups (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL UNIQUE,
    color       TEXT,
    sort_order  INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS clip_items (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    content_hash     TEXT NOT NULL UNIQUE,
    kind             TEXT NOT NULL,
    detected_subtype TEXT NOT NULL DEFAULT 'plain',
    detected_lang    TEXT,
    preview_text     TEXT NOT NULL,
    search_text      TEXT NOT NULL,
    pinyin_index     TEXT NOT NULL DEFAULT '',
    ocr_text         TEXT NOT NULL DEFAULT '',
    alias            TEXT NOT NULL DEFAULT '',
    payload_inline   TEXT,
    blob_ref         TEXT,
    thumb_ref        TEXT,
    meta_json        TEXT NOT NULL DEFAULT '{}',
    source_app_name  TEXT,
    source_app_id    TEXT,
    is_pinned        INTEGER NOT NULL DEFAULT 0,
    group_id         INTEGER REFERENCES groups(id) ON DELETE SET NULL,
    use_count        INTEGER NOT NULL DEFAULT 1,
    byte_size        INTEGER NOT NULL DEFAULT 0,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_items_pinned_updated ON clip_items(is_pinned DESC, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_items_group_updated  ON clip_items(group_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_items_kind           ON clip_items(kind, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_items_source         ON clip_items(source_app_id);

CREATE VIRTUAL TABLE IF NOT EXISTS clip_items_fts USING fts5(
    search_text,
    alias,
    pinyin_index,
    ocr_text,
    source_app_name,
    content='clip_items',
    content_rowid='id',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS clip_items_ai AFTER INSERT ON clip_items BEGIN
    INSERT INTO clip_items_fts(rowid, search_text, alias, pinyin_index, ocr_text, source_app_name)
    VALUES (new.id, new.search_text, new.alias, new.pinyin_index, new.ocr_text, COALESCE(new.source_app_name, ''));
END;

CREATE TRIGGER IF NOT EXISTS clip_items_ad AFTER DELETE ON clip_items BEGIN
    INSERT INTO clip_items_fts(clip_items_fts, rowid, search_text, alias, pinyin_index, ocr_text, source_app_name)
    VALUES ('delete', old.id, old.search_text, old.alias, old.pinyin_index, old.ocr_text, COALESCE(old.source_app_name, ''));
END;
"#;

const HISTORY_INDEXES_V3: &str = r#"
CREATE INDEX IF NOT EXISTS idx_items_pin_order
    ON clip_items(pin_order ASC, updated_at DESC)
    WHERE pin_order IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_items_last_pasted
    ON clip_items(last_pasted_at DESC);
CREATE INDEX IF NOT EXISTS idx_items_subtype_updated
    ON clip_items(detected_subtype, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_items_blob_ref
    ON clip_items(blob_ref)
    WHERE blob_ref IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_items_thumb_ref
    ON clip_items(thumb_ref)
    WHERE thumb_ref IS NOT NULL;
DROP TRIGGER IF EXISTS clip_items_au;
CREATE TRIGGER clip_items_au
AFTER UPDATE OF search_text, alias, pinyin_index, ocr_text, source_app_name ON clip_items BEGIN
    INSERT INTO clip_items_fts(clip_items_fts, rowid, search_text, alias, pinyin_index, ocr_text, source_app_name)
    VALUES ('delete', old.id, old.search_text, old.alias, old.pinyin_index, old.ocr_text, COALESCE(old.source_app_name, ''));
    INSERT INTO clip_items_fts(rowid, search_text, alias, pinyin_index, ocr_text, source_app_name)
    VALUES (new.id, new.search_text, new.alias, new.pinyin_index, new.ocr_text, COALESCE(new.source_app_name, ''));
END;
INSERT OR REPLACE INTO schema_meta(key, value) VALUES ('version', '3');
"#;

const VAULT_SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS vault_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS vault_entries (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    title        TEXT NOT NULL,
    username     TEXT NOT NULL,
    password     TEXT NOT NULL,
    note         TEXT NOT NULL DEFAULT '',
    auto_submit  INTEGER NOT NULL DEFAULT 1,
    pinyin_index TEXT NOT NULL DEFAULT '',
    updated_at   INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_vault_updated ON vault_entries(updated_at DESC);
INSERT OR REPLACE INTO schema_meta_ignore(key, value) VALUES ('noop', '1');
"#;

const VAULT_SCHEMA_CLEAN: &str = r#"
CREATE TABLE IF NOT EXISTS vault_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS vault_entries (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    title        TEXT NOT NULL,
    username     TEXT NOT NULL,
    password     TEXT NOT NULL,
    note         TEXT NOT NULL DEFAULT '',
    auto_submit  INTEGER NOT NULL DEFAULT 1,
    pinyin_index TEXT NOT NULL DEFAULT '',
    updated_at   INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_vault_updated ON vault_entries(updated_at DESC);
INSERT OR REPLACE INTO vault_meta(key, value) VALUES ('version', '1');
"#;

pub fn migrate_history_db(conn: &Connection) -> Result<(), StorageError> {
    let _ = VAULT_SCHEMA_V1;
    conn.execute_batch(HISTORY_SCHEMA_V1)
        .map_err(|e| StorageError::Database(format!("history v1 migration failed: {e}")))?;

    let mut cols = BTreeSet::new();
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(clip_items)")
            .map_err(|e| StorageError::Database(format!("inspect clip_items: {e}")))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| StorageError::Database(e.to_string()))?;
        for col in rows {
            cols.insert(col.map_err(|e| StorageError::Database(e.to_string()))?);
        }
    }

    let additions = [
        (
            "pin_order",
            "ALTER TABLE clip_items ADD COLUMN pin_order INTEGER",
        ),
        (
            "paste_count",
            "ALTER TABLE clip_items ADD COLUMN paste_count INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "last_pasted_at",
            "ALTER TABLE clip_items ADD COLUMN last_pasted_at INTEGER",
        ),
        (
            "paste_apps_json",
            "ALTER TABLE clip_items ADD COLUMN paste_apps_json TEXT NOT NULL DEFAULT '{}'",
        ),
        (
            "is_sensitive",
            "ALTER TABLE clip_items ADD COLUMN is_sensitive INTEGER NOT NULL DEFAULT 0",
        ),
    ];
    for (name, ddl) in additions {
        if !cols.contains(name) {
            conn.execute_batch(ddl).map_err(|e| {
                StorageError::Database(format!("history add column {name} failed: {e}"))
            })?;
        }
    }

    conn.execute_batch(HISTORY_INDEXES_V3)
        .map_err(|e| StorageError::Database(format!("history v3 index migration failed: {e}")))?;
    Ok(())
}

pub fn migrate_vault_db(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(VAULT_SCHEMA_CLEAN)
        .map_err(|e| StorageError::Database(format!("vault migration failed: {e}")))
}
