-- Frozen ClipboardX history.db schema v3 fixture with legacy payload_inline/blob_ref columns,
-- duplicate top-pin slots, legacy masked previews, a >64 KiB blob-backed rich-text row, tags,
-- groups, favorite locks, and an existing item_formats row.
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
    updated_at       INTEGER NOT NULL,
    pin_order        INTEGER,
    paste_count      INTEGER NOT NULL DEFAULT 0,
    last_pasted_at   INTEGER,
    paste_apps_json  TEXT NOT NULL DEFAULT '{}',
    sync_uuid        TEXT,
    derived_text     TEXT,
    lifecycle_state  TEXT NOT NULL DEFAULT 'active',
    deleted_at       INTEGER,
    hlc_clock        TEXT NOT NULL DEFAULT ''
);

CREATE TABLE item_formats (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id     INTEGER NOT NULL REFERENCES clip_items(id) ON DELETE CASCADE,
    tier        TEXT NOT NULL,
    os_kind     TEXT,
    format_name TEXT NOT NULL,
    inline_data BLOB,
    blob_hash   TEXT,
    byte_size   INTEGER NOT NULL DEFAULT 0,
    sort_order  INTEGER NOT NULL DEFAULT 0,
    UNIQUE(item_id, tier, format_name)
);

CREATE TABLE tags (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT NOT NULL UNIQUE,
    color      TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE item_tags (
    item_id INTEGER NOT NULL REFERENCES clip_items(id) ON DELETE RESTRICT,
    tag_id  INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (item_id, tag_id)
);

CREATE TABLE favorite_locks (
    item_id   INTEGER PRIMARY KEY REFERENCES clip_items(id) ON DELETE RESTRICT,
    locked_at INTEGER NOT NULL
);

CREATE TABLE sync_oplog (
    seq          INTEGER PRIMARY KEY AUTOINCREMENT,
    sync_uuid    TEXT NOT NULL,
    op_kind      TEXT NOT NULL,
    hlc_clock    TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at   INTEGER NOT NULL
);

INSERT INTO groups (id, name, color, sort_order, created_at)
VALUES (1, 'Projects', '#224466', 1, 1700000002500);

INSERT INTO tags (id, name, color, created_at) VALUES
    (1, 'work', '#1188cc', 1700000002600),
    (2, 'urgent', '#cc3311', 1700000002700);

-- Rows 10 and 11 intentionally share the same duplicate top-pin slot 1.
INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at,
    pin_order, paste_count, last_pasted_at, paste_apps_json,
    sync_uuid, derived_text, lifecycle_state, deleted_at, hlc_clock
) VALUES (
    10, 'v3_pinned_alpha_hash', 'text', 'plain', NULL,
    'pinned alpha', 'pinned alpha', '', '', 'Alpha alias',
    'pinned alpha', NULL, NULL, '{}', 'Editor', 'editor.exe',
    0, 1, 2, 12, 1700000003000, 1700000003000,
    1, 2, 1700000004000, '{"editor":2}',
    NULL, NULL, 'active', NULL, ''
);

INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at,
    pin_order, paste_count, last_pasted_at, paste_apps_json,
    sync_uuid, derived_text, lifecycle_state, deleted_at, hlc_clock
) VALUES (
    11, 'v3_pinned_beta_hash', 'text', 'plain', NULL,
    'pinned beta', 'pinned beta', '', '', '',
    'pinned beta', NULL, NULL, '{}', 'Browser', 'browser.exe',
    1, NULL, 1, 11, 1700000005000, 1700000005000,
    1, 0, NULL, '{}',
    NULL, NULL, 'active', NULL, ''
);

-- Legacy masked preview with boolean `masked_preview` marker.
INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at,
    pin_order, paste_count, last_pasted_at, paste_apps_json,
    sync_uuid, derived_text, lifecycle_state, deleted_at, hlc_clock
) VALUES (
    12, 'v3_masked_secret_hash', 'text', 'plain', NULL,
    '**********', 'secret recovery token alpha beta', '', '', '',
    'secret recovery token alpha beta', NULL, NULL, '{"masked_preview":true,"source":"legacy"}',
    'PasswordManager', 'pm.exe',
    0, NULL, 1, 31, 1700000006000, 1700000006000,
    NULL, 0, NULL, '{}',
    NULL, NULL, 'active', NULL, ''
);

-- Legacy masked preview with string `masked_preview` equal to the persisted masked preview.
INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at,
    pin_order, paste_count, last_pasted_at, paste_apps_json,
    sync_uuid, derived_text, lifecycle_state, deleted_at, hlc_clock
) VALUES (
    13, 'v3_masked_rich_hash', 'rich_text', 'plain', NULL,
    'masked-preview', 'Recovered rich secret preview text', '', '', '',
    '{"plain":"Recovered rich secret preview text","html":"<p>Recovered rich secret preview text</p>","rtf":""}',
    NULL, NULL, '{"masked_preview":"masked-preview"}', 'Browser', 'browser.exe',
    0, NULL, 1, 98, 1700000007000, 1700000007000,
    NULL, 0, NULL, '{}',
    NULL, NULL, 'active', NULL, ''
);

-- Legacy >64 KiB rich-text JSON stored only in CAS blob_ref (hash of v3_large_rich_payload.json).
INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at,
    pin_order, paste_count, last_pasted_at, paste_apps_json,
    sync_uuid, derived_text, lifecycle_state, deleted_at, hlc_clock
) VALUES (
    14, 'v3_large_rich_hash', 'rich_text', 'plain', NULL,
    'Legacy large rich row', 'Legacy large rich row', '', '', '',
    NULL, 'c0b5a2c698fc0ea5591d5e52d2f5ff11acd979d88837ab0fb80c05b13d811529', NULL,
    '{}', 'Word', 'winword.exe',
    0, NULL, 1, 79272, 1700000008000, 1700000008000,
    NULL, 0, NULL, '{}',
    NULL, NULL, 'active', NULL, ''
);

-- Legacy image row backed by a CAS blob reference.
INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at,
    pin_order, paste_count, last_pasted_at, paste_apps_json,
    sync_uuid, derived_text, lifecycle_state, deleted_at, hlc_clock
) VALUES (
    15, 'v3_image_hash', 'image', 'plain', NULL,
    '[image]', '[image]', '', '', '',
    NULL, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', NULL,
    '{"width":640,"height":480}', 'Screenshot', 'screenshot.exe',
    0, NULL, 1, 12345, 1700000009000, 1700000009000,
    NULL, 0, NULL, '{}',
    NULL, NULL, 'active', NULL, ''
);

-- Row with a pre-existing item_formats row that must not be overwritten by legacy backfill.
INSERT INTO clip_items (
    id, content_hash, kind, detected_subtype, detected_lang,
    preview_text, search_text, pinyin_index, ocr_text, alias,
    payload_inline, blob_ref, thumb_ref, meta_json, source_app_name, source_app_id,
    is_pinned, group_id, use_count, byte_size, created_at, updated_at,
    pin_order, paste_count, last_pasted_at, paste_apps_json,
    sync_uuid, derived_text, lifecycle_state, deleted_at, hlc_clock
) VALUES (
    16, 'v3_preexisting_format_hash', 'text', 'plain', NULL,
    'already formatted', 'already formatted', '', '', '',
    'legacy duplicate payload', NULL, NULL, '{}', 'Editor', 'editor.exe',
    0, NULL, 1, 15, 1700000010000, 1700000010000,
    NULL, 0, NULL, '{}',
    NULL, NULL, 'active', NULL, ''
);

INSERT INTO item_formats (item_id, tier, os_kind, format_name, inline_data, blob_hash, byte_size, sort_order)
VALUES (10, 'canonical', NULL, 'text/plain', X'70696E6E656420616C706861', NULL, 12, 0);
INSERT INTO item_formats (item_id, tier, os_kind, format_name, inline_data, blob_hash, byte_size, sort_order)
VALUES (16, 'canonical', NULL, 'text/plain', X'6B65707420666F726D6174', NULL, 11, 0);

INSERT INTO item_tags (item_id, tag_id) VALUES (10, 1), (11, 2);
INSERT INTO favorite_locks (item_id, locked_at) VALUES (11, 1700000005500);
INSERT INTO sync_oplog (seq, sync_uuid, op_kind, hlc_clock, payload_json, created_at)
VALUES (1, '0190f5c0-0000-7000-8000-000000000001', 'upsert', 'legacy-hlc-1', '{}', 1700000003000);

INSERT INTO schema_meta (key, value) VALUES ('version', '3');
