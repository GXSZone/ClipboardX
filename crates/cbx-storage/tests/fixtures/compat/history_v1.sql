-- Frozen ClipboardX history.db schema v1 fixture (pre-FTS, legacy payload_inline/blob_ref columns).
CREATE TABLE schema_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE groups (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL UNIQUE,
    color       TEXT,
    sort_order  INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);

CREATE TABLE clip_items (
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

INSERT INTO groups (id, name, color, sort_order, created_at)
VALUES (1, 'LegacyWork', '#336699', 2, 1700000000000);

INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at
) VALUES (
    1, 'legacy_v1_text_hash_0001', 'text', 'plain', NULL,
    'legacy v1 plain note', 'legacy v1 plain note', 'legacy', 'ocr-legacy', 'Old note',
    'legacy v1 plain note', NULL, NULL, '{}', 'Notepad', 'notepad.exe',
    1, 1, 3, 20, 1700000000000, 1700000001000
);

INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at
) VALUES (
    2, 'legacy_v1_rich_hash_0002', 'rich_text', 'plain', NULL,
    'Legacy rich summary', 'Legacy rich summary', '', '', '',
    '{"plain":"Legacy rich summary","html":"<b>Legacy rich summary</b>","rtf":"{\rtf1 rich}"}',
    NULL, NULL, '{}', 'Word', 'winword.exe',
    0, NULL, 1, 96, 1700000002000, 1700000002000
);

INSERT INTO schema_meta (key, value) VALUES ('version', '1');
