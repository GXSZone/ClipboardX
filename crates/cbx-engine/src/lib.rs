#![forbid(unsafe_code)]

//! Pure-safe core search, content inspection, SoA hot-index, and single-writer actor engine
//! for ClipboardX:
//! - Capability-driven OS directory resolution ([`AppPaths`]) and atomic TOML [`ConfigStore`]
//! - Offline subtype inspection, color/URL/timestamp/JWT/Base64/syntax parsers, and semantic detectors
//! - Hybrid frecency + foreground-app search fusion, pinyin indexing, and bounded regex evaluation
//! - Structure-of-Arrays [`HotIndex`], wait-free [`RenderSnapshot`] publishing, and [`CoreEngineActor`]
//! - Password-free vault row projections, Ditto streaming migration, and encrypted `.cbx` archives

pub mod actor;
pub mod archive;
pub mod coalescer;
pub mod config;
pub mod ditto;
pub mod engine;
pub mod hot_index;
pub mod inspector;
pub mod parsers;
pub mod paths;
pub mod pinyin_index;
pub mod search;
pub mod semantic;
pub mod service;
pub mod snapshot;
pub mod text_hygiene;
pub mod vault_service;

pub use actor::{CoreEngineActor, EngineCommand};
pub use archive::{
    CbxArchive, CbxExportStats, CbxImportStats, merge_imported_config_for_os,
    sanitize_config_for_archive,
};
pub use cbx_storage_sqlite::detect_default_ditto_db_path;
pub use coalescer::{ClipboardCoalescer, CoalesceDecision};
pub use config::ConfigStore;
pub use ditto::{DittoImportStats, import_ditto_database};
pub use engine::{CoreEngine, DEFAULT_SNAPSHOT_QUERY_LIMIT, EngineWakeup, ViewFilterState};
pub use hot_index::{DEFAULT_HOT_INDEX_SOFT_CAP, HotIndex};
pub use inspector::{
    InspectionResult, inspect_text, parse_data_image_uri, parse_hex_color_normalized,
    strip_tracking_params,
};
pub use parsers::{
    ColorFormats, JwtParts, SyntaxTokenKind, TimestampFormats, UrlParts, compute_color_formats,
    decode_base64_bytes, decode_base64_utf8, decode_jwt, format_unix_timestamp,
    format_unix_timestamp_with_offset, parse_url_parts, tokenize_syntax,
};
pub use paths::AppPaths;
pub use pinyin_index::build_pinyin_index;
pub use search::{
    MAX_HIGHLIGHT_RANGES, MAX_REGEX_PATTERN_BYTES, ParsedQuery, SearchContext,
    columns_match_filter_tab, filter_and_rank_candidates, filter_and_rank_candidates_with_context,
    highlight_match_ranges, matches_filter_tab, parse_query,
};
pub use semantic::{
    analyze_semantics, clean_url_tracking, detect_otp_code, detect_sensitive_credential, is_cidr,
    is_curl_command, is_email, is_ip_address, is_sql_statement, is_tracking_query_key,
    mask_sensitive_text, parse_cron_expression, shannon_entropy,
};
pub use service::{ClipboardService, DeletedClipSnapshot};
pub use snapshot::{RenderSnapshot, SnapshotReadHandle};
pub use text_hygiene::{
    format_bytes, is_high_confidence_secret_text, matches_any_ignore_regex,
    merge_plain_texts_in_order, sanitize_preview_text, validate_ignore_regex,
};
pub use vault_service::VaultService;
