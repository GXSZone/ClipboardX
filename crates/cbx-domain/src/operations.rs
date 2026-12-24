//! Inputs and results of history, vault and archive operations shared by the engine, the host
//! and the UI.
use crate::{
    ClipItem, ClipItemId, ClipboardXError, FilterTab, FormatTier, GroupId, OsKind, StorageError,
};

/// Input representation row persisted inside `item_formats` (`1:N` per logical clip item).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFormatRecord {
    pub tier: FormatTier,
    pub os_kind: Option<OsKind>,
    pub format_name: String,
    pub inline_data: Option<Vec<u8>>,
    pub blob_hash: Option<String>,
    pub byte_size: u64,
}
impl NewFormatRecord {
    /// Constructs an inline canonical MIME representation.
    pub fn canonical_inline(format_name: impl Into<String>, bytes: Vec<u8>) -> Self {
        let byte_size = bytes.len() as u64;
        Self {
            tier: FormatTier::Canonical,
            os_kind: None,
            format_name: format_name.into(),
            inline_data: Some(bytes),
            blob_hash: None,
            byte_size,
        }
    }

    /// Constructs a CAS-blob-backed canonical MIME representation.
    pub fn canonical_blob(
        format_name: impl Into<String>,
        blob_hash: String,
        byte_size: u64,
    ) -> Self {
        Self {
            tier: FormatTier::Canonical,
            os_kind: None,
            format_name: format_name.into(),
            inline_data: None,
            blob_hash: Some(blob_hash),
            byte_size,
        }
    }

    /// Constructs an inline OS-specific raw clipboard representation.
    pub fn native_inline(os_kind: OsKind, format_name: impl Into<String>, bytes: Vec<u8>) -> Self {
        let byte_size = bytes.len() as u64;
        Self {
            tier: FormatTier::NativeRaw,
            os_kind: Some(os_kind),
            format_name: format_name.into(),
            inline_data: Some(bytes),
            blob_hash: None,
            byte_size,
        }
    }

    /// Constructs a CAS-blob-backed OS-specific raw clipboard representation.
    pub fn native_blob(
        os_kind: OsKind,
        format_name: impl Into<String>,
        blob_hash: String,
        byte_size: u64,
    ) -> Self {
        Self {
            tier: FormatTier::NativeRaw,
            os_kind: Some(os_kind),
            format_name: format_name.into(),
            inline_data: None,
            blob_hash: Some(blob_hash),
            byte_size,
        }
    }
}
/// Memory and item-count budget bounding in-memory undo snapshot capture during bulk deletions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UndoCaptureBudget {
    pub max_items: usize,
    pub max_single_blob_bytes: usize,
    pub max_total_blob_bytes: usize,
}
/// Lossless in-memory snapshot captured immediately before deleting a clip item so
/// short-lived undo can restore metadata, tags, `derived_text`, `1:N` formats, pin/group state,
/// and bounded CAS blob payloads.
#[derive(Debug, Clone)]
pub struct DeletedClipSnapshot {
    pub item: ClipItem,
    pub formats: Vec<NewFormatRecord>,
    pub format_blobs: Vec<(String, Vec<u8>)>,
    pub thumb_bytes: Option<Vec<u8>>,
}
pub type BatchDeleteOutcome = (usize, Vec<DeletedClipSnapshot>);
pub type BatchRestoreOutcome = (usize, Option<ClipItemId>);
/// Active UI filter criteria driving [`CoreEngine`] snapshot materialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewFilterState {
    pub active_tab: FilterTab,
    pub active_group_id: Option<GroupId>,
    pub search_query: String,
    pub active_app: Option<String>,
    pub limit: usize,
}
impl Default for ViewFilterState {
    fn default() -> Self {
        Self {
            active_tab: FilterTab::All,
            active_group_id: None,
            search_query: String::new(),
            active_app: None,
            limit: DEFAULT_SNAPSHOT_QUERY_LIMIT,
        }
    }
}
/// Summary counts returned after exporting a `.cbx` migration package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CbxExportStats {
    pub history_exported: usize,
    pub groups_exported: usize,
    pub vault_exported: usize,
    pub vault_skipped_unencrypted: bool,
    pub vault_skipped_locked: bool,
    pub blobs_exported: usize,
    pub encrypted: bool,
    pub config_exported: bool,
}
/// Summary counts returned after importing a `.cbx` migration package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CbxImportStats {
    pub history_imported: usize,
    pub history_skipped_duplicates: usize,
    pub groups_created: usize,
    pub vault_imported: usize,
    pub vault_skipped_duplicates: usize,
    pub encrypted: bool,
    pub config_imported: bool,
    pub source_os: Option<OsKind>,
    /// Count of `thumb_ref`/format `blob_hash` references that pointed at blobs absent from both
    /// the archive and the local CAS and were therefore cleared during import.
    pub dangling_blob_refs_cleared: usize,
}
/// Summary statistics returned after importing a Ditto SQLite database.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DittoImportStats {
    pub imported_items: usize,
    pub skipped_duplicates: usize,
    pub groups_created: usize,
    pub skipped_unsupported: usize,
}

/// Outcome of one [`DittoImportRun::step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DittoImportStep {
    /// `processed` of `total` source clips are done.
    Progress {
        processed: usize,
        total: usize,
    },
    Finished(DittoImportStats),
}

/// Incremental Ditto import: each step does a bounded amount of work so the history writer
/// stays available to other requests between steps.
pub trait DittoImportRun: Send {
    fn step(&mut self) -> Result<DittoImportStep, crate::ClipboardXError>;
}
/// Structured classification for vault unlock, initialization, and passphrase-rotation failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultFailureKind {
    PassphraseTooShort,
    WrongPassphrase,
    KeyMismatch,
    Locked,
    Other(String),
}
impl VaultFailureKind {
    /// Classifies a [`ClipboardXError`] returned by vault operations without substring matching.
    pub fn classify(err: &ClipboardXError) -> Self {
        match err {
            ClipboardXError::Storage(StorageError::VaultPassphraseTooShort) => {
                Self::PassphraseTooShort
            }
            ClipboardXError::Storage(StorageError::InvalidMasterPassword) => Self::WrongPassphrase,
            ClipboardXError::Storage(StorageError::VaultKeyMismatch(_)) => Self::KeyMismatch,
            ClipboardXError::Storage(StorageError::VaultLocked) => Self::Locked,
            other => Self::Other(other.to_string()),
        }
    }
}
/// Default maximum number of clip rows materialized per [`RenderSnapshot`].
pub const DEFAULT_SNAPSHOT_QUERY_LIMIT: usize = 500;
/// `Send`-safe plan capturing which vault passphrase mutation to run on a background thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultPassphraseChangePlan {
    pub has_passphrase: bool,
    pub unlocked: bool,
    pub cache_trusted: bool,
}
/// Legacy minimum accepted only when opening data written before the stricter policy.
pub const MIN_LEGACY_AEAD_PASSPHRASE_BYTES: usize = 4;
