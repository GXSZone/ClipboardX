#![forbid(unsafe_code)]

//! Unified persistence layer for ClipboardX:
//! - Standard plaintext SQLite 3 history repository (`history.db`) with 0ms keyless startup
//! - Keyless content-addressed plaintext/LZ77-compressed CAS blob store (`blobs/*.blob`)
//!   with lossless WebP image optimization
//! - Mandatory master-passphrase encrypted isolated credential vault (`vault.db`) sealed with
//!   `Argon2id` + `XChaCha20-Poly1305` envelope encryption and `ChaCha20` database pages
//! - Policy-driven OS keyring / local protected key management and Ditto streaming migration

pub mod aead_envelope;
pub mod compress;
pub mod crypto;
pub mod ditto;
mod fault_log;
pub mod fs_atomic;
pub mod history_eviction_pool;
pub mod history_formats;
pub mod history_maintenance;
pub mod history_merge;
pub mod history_queries;
pub mod history_repo;
pub mod history_sync;
mod history_sync_apply;
mod history_sync_export;
pub mod keyring;
pub mod migrations;
pub mod vault;
mod vault_envelope;

/// Maximum SQLite WAL file size retained after checkpointing (16 MiB) for both `history.db`
/// and `vault.db`, preventing multi-hundred-megabyte WAL high-water retention on disk.
pub const SQLITE_JOURNAL_SIZE_LIMIT_BYTES: i64 = 16 * 1024 * 1024;

/// Automatic SQLite WAL checkpoint page threshold (`256` 4 KiB pages ≈ 1 MiB) keeping resident
/// `history.db-wal` size compact instead of idling at SQLite's default 1,000-page (~4.2 MiB) cap.
pub const SQLITE_WAL_AUTOCHECKPOINT_PAGES: i64 = 256;

pub use aead_envelope::{
    AEAD_KEY_LEN, AEAD_NONCE_LEN, AEAD_SALT_LEN, AEAD_TAG_LEN, AeadEnvelope, AeadEnvelopeKey,
    DEFAULT_ARGON2_M_COST_KIB, DEFAULT_ARGON2_T_COST, MIN_AEAD_PASSPHRASE_BYTES,
    MIN_LEGACY_AEAD_PASSPHRASE_BYTES, generate_aead_nonce, generate_aead_salt,
    validate_aead_passphrase,
};
pub use compress::{compress_lz77, decompress_lz77, is_likely_precompressed};
pub use crypto::{
    BlobStore, BoundedBgraImage, BoundedPreviewImage, compute_downscaled_dimensions,
    decode_image_to_bgra_for_gpu, downscale_image_for_gpu_budget, generate_strong_password,
    sha256_hex,
};
pub use ditto::{
    DittoClip, DittoDatabaseExport, DittoGroup, DittoStreamItem, convert_dib_to_png,
    detect_default_ditto_db_path, export_ditto_database, read_ditto_database,
    stream_ditto_database,
};
pub use fs_atomic::{
    rename_replacing_with_retry, unique_temp_path, write_bytes_atomic,
    write_bytes_atomic_if_absent, write_bytes_atomic_owner_only,
};
pub use history_eviction_pool::{
    MAX_PENDING_EVICTION_POOL_BYTES, MAX_PENDING_EVICTION_POOL_ITEMS, PENDING_EVICTION_GRACE_MS,
    PRUNE_RETENTION_STAGE1_BATCH_LIMIT, PruneRetentionOutcome, normalize_tag_input,
};
pub use history_formats::{NewFormatRecord, SyncOplogRecord};
pub use history_maintenance::validate_group_name;
pub use history_merge::{IngestWriteOutcome, SAME_PLAIN_MERGE_WINDOW_MS, source_apps_compatible};
pub use history_queries::{ColdSearchQuery, SearchCandidate, estimate_search_candidate_bytes};
pub use history_repo::{
    ClipRepo, HistoryStore, ImportClipOptions, NewClipRecord, RetentionRepo,
    SQLITE3_PLAINTEXT_HEADER, SyncOplogRepo, TaxonomyRepo,
};
pub use history_sync::{
    GROUP_SYNC_OP_UUID_PREFIX, SYNC_INLINE_FORMAT_MAX_BYTES, SyncBatchEvent, SyncClipEnvelope,
    SyncFormatPayload, SyncGroupOp, collect_sync_batch_blob_hashes, sanitize_meta_json_for_sync,
};
pub use keyring::{CachedDerivedSyncKey, OsSecretStore, StoredSyncCredentialsWithCache};
pub use migrations::{migrate_history_db, migrate_vault_db};
pub use vault::VaultStore;
