#![forbid(unsafe_code)]

//! Unified encrypted storage persistence layer for ClipboardX:
//! - Content-addressed `XChaCha20-Poly1305` encrypted blob persistence, HKDF subkey derivation,
//!   transparent LZ77 block compression, and lossless image optimization
//! - SQLite3 Multiple Ciphers (`ChaCha20-Poly1305`) repositories for `history.db` and `vault.db`
//!   with strict in-memory temporary tables (`PRAGMA temp_store = MEMORY`)
//! - Password-free vault row projections and on-demand zeroizing secret detail queries
//! - Policy-driven OS keyring / local protected master-key management and Ditto streaming migration

pub mod compress;
pub mod crypto;
pub mod ditto;
pub mod history_maintenance;
pub mod history_queries;
pub mod history_repo;
pub mod keyring;
pub mod migrations;
pub mod vault;

pub use compress::{compress_lz77, decompress_lz77, is_likely_precompressed};
pub use crypto::{BlobStore, CryptoKeys, generate_strong_password, sha256_hex};
pub use ditto::{
    DittoClip, DittoDatabaseExport, DittoGroup, DittoStreamItem, convert_dib_to_png,
    detect_default_ditto_db_path, export_ditto_database, read_ditto_database,
    stream_ditto_database,
};
pub use history_queries::SearchCandidate;
pub use history_repo::{HistoryStore, ImportClipOptions, NewClipRecord};
pub use keyring::OsSecretStore;
pub use migrations::{migrate_history_db, migrate_vault_db};
pub use vault::VaultStore;
