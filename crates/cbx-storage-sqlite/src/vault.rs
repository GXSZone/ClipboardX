//! Encrypted `vault.db` repository:
//! - Enforces `PRAGMA temp_store = MEMORY`.
//! - `list_row_metas()` strictly projects password-free [`VaultRowMeta`] (SQL omits `password`).
//! - `load_secret()` fetches [`VaultSecretDetail`] (`ZeroizeOnDrop`) on demand by primary key.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cbx_model::{StorageError, VaultEntryDraft, VaultEntryId, VaultRowMeta, VaultSecretDetail};
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::migrations::migrate_vault_db;

const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Isolated encrypted account vault repository (`vault.db`).
pub struct VaultRepository {
    conn: Connection,
}

impl VaultRepository {
    /// Opens an unlocked `vault.db` with `PRAGMA temp_store = MEMORY` enforced.
    pub fn open(db_path: &Path, dek_hex: &str) -> Result<Self, StorageError> {
        if dek_hex.len() != 64 || !dek_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(StorageError::Crypto(
                "invalid vault key: expected 64 ASCII hex chars".to_owned(),
            ));
        }
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| StorageError::Database(format!("create vault dir failed: {e}")))?;
        }
        let conn = Connection::open(db_path)
            .map_err(|e| StorageError::Database(format!("open vault.db failed: {e}")))?;
        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(|e| StorageError::Database(e.to_string()))?;

        let pragma_sql = Zeroizing::new(format!(
            "PRAGMA cipher = 'chacha20'; \
             PRAGMA key = \"x'{dek_hex}'\"; \
             PRAGMA busy_timeout = {SQLITE_BUSY_TIMEOUT_MS}; \
             PRAGMA journal_mode = WAL; \
             PRAGMA synchronous = NORMAL; \
             PRAGMA foreign_keys = ON; \
             PRAGMA cache_size = -1024; \
             PRAGMA temp_store = MEMORY;"
        ));
        conn.execute_batch(&pragma_sql)
            .map_err(|e| StorageError::Crypto(format!("unlock vault.db failed: {e}")))?;
        let _: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(|_| StorageError::InvalidMasterPassword)?;
        migrate_vault_db(&conn)?;
        Ok(Self { conn })
    }

    pub fn temp_store_mode(&self) -> Result<i64, StorageError> {
        self.conn
            .query_row("PRAGMA temp_store", [], |r| r.get(0))
            .map_err(|e| StorageError::Database(e.to_string()))
    }

    pub fn shrink_memory(&self) {
        let _ = self.conn.execute_batch("PRAGMA shrink_memory;");
    }

    pub fn insert_entry(
        &self,
        draft: &VaultEntryDraft,
        pinyin_index: &str,
        now_ms: i64,
    ) -> Result<VaultEntryId, StorageError> {
        self.conn
            .execute(
                "INSERT INTO vault_entries (title, username, password, note, auto_submit, pinyin_index, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    draft.title,
                    draft.username,
                    draft.password.as_str(),
                    draft.note,
                    i32::from(draft.auto_submit),
                    pinyin_index,
                    now_ms,
                ],
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        Ok(VaultEntryId(self.conn.last_insert_rowid()))
    }

    /// Lists password-free vault row projections — SQL never selects the `password` column.
    pub fn list_row_metas(&self) -> Result<Vec<VaultRowMeta>, StorageError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, title, username, note, auto_submit, updated_at
                 FROM vault_entries ORDER BY updated_at DESC",
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                let title: String = r.get(1)?;
                let username: String = r.get(2)?;
                let note: String = r.get(3)?;
                let auto_submit: i64 = r.get(4)?;
                Ok(VaultRowMeta {
                    id: VaultEntryId(r.get(0)?),
                    title: Arc::from(title),
                    username: Arc::from(username),
                    note: Arc::from(note),
                    auto_submit: auto_submit != 0,
                    updated_at_ms: r.get(5)?,
                })
            })
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StorageError::Database(e.to_string()))?);
        }
        Ok(out)
    }

    /// Loads ephemeral plaintext credentials for a single entry on demand.
    pub fn load_secret(&self, id: VaultEntryId) -> Result<Option<VaultSecretDetail>, StorageError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, title, username, password, note, auto_submit, updated_at
                 FROM vault_entries WHERE id = ?1",
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        stmt.query_row(params![id.0], |r| {
            let pwd: String = r.get(3)?;
            let auto_submit: i64 = r.get(5)?;
            Ok(VaultSecretDetail {
                id: VaultEntryId(r.get(0)?),
                title: r.get(1)?,
                username: r.get(2)?,
                password: Zeroizing::new(pwd),
                note: r.get(4)?,
                auto_submit: auto_submit != 0,
                updated_at_ms: r.get(6)?,
            })
        })
        .optional()
        .map_err(|e| StorageError::Database(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_uses_memory_temp_store_and_separates_meta_from_secret() {
        let path = std::env::temp_dir().join(format!("cbx-vault-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let key = "33".repeat(32);
        let repo = VaultRepository::open(&path, &key).ok();
        assert!(repo.is_some());
        if let Some(repo) = repo {
            assert_eq!(repo.temp_store_mode().ok(), Some(2));
            let draft = VaultEntryDraft {
                title: "GitHub".to_owned(),
                username: "dev".to_owned(),
                password: Zeroizing::new("TopSecret123!".to_owned()),
                note: "work".to_owned(),
                auto_submit: true,
            };
            let id = repo.insert_entry(&draft, "github", 1_700_000_000_000).ok();
            assert!(id.is_some());
            let metas = repo.list_row_metas().ok().unwrap_or_default();
            assert_eq!(metas.len(), 1);
            assert_eq!(metas[0].title.as_ref(), "GitHub");
            if let Some(vid) = id {
                let secret = repo.load_secret(vid).ok().flatten();
                assert!(secret.is_some());
                if let Some(s) = secret {
                    assert_eq!(s.password.as_str(), "TopSecret123!");
                }
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}
