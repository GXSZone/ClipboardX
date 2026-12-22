-- Frozen ClipboardX vault.db schema v1 fixture (pre login_url/category/totp_secret columns).
CREATE TABLE vault_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE vault_entries (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    title        TEXT NOT NULL,
    username     TEXT NOT NULL,
    password     TEXT NOT NULL,
    note         TEXT NOT NULL DEFAULT '',
    auto_submit  INTEGER NOT NULL DEFAULT 1,
    pinyin_index TEXT NOT NULL DEFAULT '',
    updated_at   INTEGER NOT NULL
);

CREATE INDEX idx_vault_updated ON vault_entries(updated_at DESC);

INSERT INTO vault_meta (key, value) VALUES ('version', '1');

INSERT INTO vault_entries (id, title, username, password, note, auto_submit, pinyin_index, updated_at)
VALUES (1, 'Legacy Bank', 'alice@example.com', 'legacy-cipher-password-placeholder', 'security answers in note', 1, 'yinhang', 1700000011000);

INSERT INTO vault_entries (id, title, username, password, note, auto_submit, pinyin_index, updated_at)
VALUES (2, 'Legacy SSH', 'root', 'legacy-cipher-ssh-placeholder', '', 0, 'ssh', 1700000012000);
