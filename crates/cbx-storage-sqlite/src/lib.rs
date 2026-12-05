#![forbid(unsafe_code)]

//! pure-safe encrypted SQLCipher persistence layer:
//! - 100% backward-compatible with v0.x `history.db` & `vault.db` (SQLite3MC ChaCha20).
//! - Forces `PRAGMA temp_store = MEMORY` on both databases (no plaintext temp spill).
//! - Adds v3 partial indexes (`blob_ref`, `thumb_ref`, `detected_subtype`) so GC & filters never full-scan.
//! - Provides `clear_history_keep_favorites_and_accounts()` preserving favorites, credential clips, and `vault.db`.
//! - Vault list queries strictly project password-free `VaultRowMeta` (never `SELECT password`).

pub mod history;
pub mod migrations;
pub mod vault;

pub use history::{HistoryRepository, NewClipInput, QuickClearReport};
pub use vault::VaultRepository;
