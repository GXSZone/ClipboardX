-- Counterexample: malformed legacy schema missing required columns (byte_size) must fail,
-- not silently reset or partially migrate.
CREATE TABLE schema_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE clip_items (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    content_hash TEXT NOT NULL UNIQUE,
    kind         TEXT NOT NULL,
    preview_text TEXT NOT NULL,
    search_text  TEXT NOT NULL,
    payload_inline TEXT,
    blob_ref     TEXT,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);

INSERT INTO clip_items (
    content_hash, kind, preview_text, search_text, payload_inline, created_at, updated_at
) VALUES ('broken_hash', 'text', 'broken row', 'broken row', 'broken row', 1700000000000, 1700000000000);

INSERT INTO schema_meta (key, value) VALUES ('version', '3');
