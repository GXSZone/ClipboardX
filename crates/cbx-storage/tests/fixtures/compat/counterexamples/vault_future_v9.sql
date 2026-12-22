-- Counterexample fixture: a future vault.db schema version newer than supported v2.
CREATE TABLE vault_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT INTO vault_meta (key, value) VALUES ('version', '9');
CREATE TABLE vault_entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL
);
