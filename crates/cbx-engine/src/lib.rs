#![forbid(unsafe_code)]

//! Pure-safe core search, content inspection, SoA hot-index, and single-writer actor engine
//! for ClipboardX:
//! - Offline `O(1)` streaming subtype inspection, color/URL/timestamp/JWT/Base64/syntax parsers,
//!   semantic detectors, and panic-isolated untrusted payload bulkheads
//! - Hybrid frecency + foreground-app search fusion, pinyin indexing, and bounded regex evaluation
//! - Structure-of-Arrays [`HotIndex`] with `u64` character-bitmask pre-filtering, wait-free
//!   [`RenderSnapshot`] publishing, and [`CoreEngineActor`]
//! - Password-free vault row projections, Ditto streaming migration, and encrypted `.cbx` archives

pub mod actor;
pub mod archive;
pub mod clip_ops;
pub mod coalescer;
pub mod cold_query;
pub mod ditto;
pub mod engine;
pub mod hot_index;
pub mod image_staging;
pub mod ingest_coalesce;
pub mod record_builder;
pub mod search;
mod search_match;
#[cfg(feature = "sync")]
pub mod service_sync;
pub mod snapshot;
pub mod vault_service;

pub use actor::{CoreEngineActor, EngineCommand};
pub use archive::{CbxArchive, CbxExportStats, CbxImportStats, merge_imported_preferences_for_os};
pub use cbx_storage::detect_default_ditto_db_path;
#[cfg(feature = "sync")]
pub use cbx_sync::{
    E2eeSyncCoordinator, InMemorySyncTransport, LanDropConfig, LanDropIngestError, LanDropServer,
    LanReceivedItem, LanSharedClip, QrEcLevel, QrMatrix, SyncDirection, SyncError, SyncRunReport,
    SyncTransport, WebDavTransport, encode_qr_code,
};
pub use clip_ops::{
    DeletedClipSnapshot, UndoCaptureBudget, capture_item_for_undo, capture_items_for_undo_bounded,
    create_text_item, ingest_event, ingest_event_detailed, load_merged_plain_text,
    purge_expired_otp_at, restore_deleted_item, update_item_text,
};
pub use coalescer::{ClipboardCoalescer, CoalesceDecision};
pub use cold_query::{query_summaries, query_summaries_with_search_context};
pub use ditto::{DittoImportStats, convert_dib_to_png_isolated, import_ditto_database};
pub use engine::{
    CoreEngine, DEFAULT_SNAPSHOT_QUERY_LIMIT, EngineWakeup, ViewFilterState,
    should_prune_retention_on_config_change, should_purge_otp_on_config_change,
};
pub use hot_index::{
    DEFAULT_HOT_INDEX_MAX_BYTES, DEFAULT_HOT_INDEX_SOFT_CAP, HotIndex, compute_haystack_char_mask,
    compute_query_required_mask, estimate_candidate_bytes,
};
pub use image_staging::{
    DEFAULT_IMAGE_STAGING_MAX_BYTES, DEFAULT_IMAGE_STAGING_MAX_FILES,
    DEFAULT_IMAGE_STAGING_MIN_AGE_SECS, ImagePasteStaging,
};
pub use ingest_coalesce::{
    IngestEventOutcome, TRANSIENT_BORROW_MAX_MS, TransientBorrowTracker,
    is_safe_to_retract_transient,
};
pub use search::{
    MAX_HIGHLIGHT_RANGES, ParsedQuery, SearchContext, columns_match_filter_tab,
    filter_and_rank_candidates, filter_and_rank_candidates_with_context, highlight_match_ranges,
    matches_filter_tab, parse_query, tags_match_filter_groups,
};
#[cfg(feature = "sync")]
pub use service_sync::LAN_QUICK_DROP_SOURCE_APP;
#[cfg(feature = "sync")]
pub use service_sync::{WebDavSyncExecutionResult, WebDavSyncOptions};
pub use snapshot::{RenderSnapshot, SnapshotReadHandle};
pub use vault_service::{VaultFailureKind, VaultService, VaultSyncHooks};
