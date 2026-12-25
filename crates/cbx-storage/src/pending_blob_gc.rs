//! Bounded post-commit CAS blob cleanup queue, commit-error classification, and retry reporting.
//!
//! Keeps post-commit blob garbage collection strictly isolated from already-committed SQLite
//! transactions so transient GC lock timeouts, reference-query failures, or unlink errors never
//! flip a committed mutation back into a rollback error.

use std::collections::BTreeMap;
use std::sync::Arc;

use cbx_domain::StorageError;

/// Maximum distinct blob hashes held in the in-memory deferred post-commit cleanup queue.
/// Any overflow beyond this cap is still reclaimed safely by periodic and startup CAS audits.
pub const MAX_PENDING_BLOB_CLEANUP_ENTRIES: usize = 4_096;

/// Maximum bounded retry attempts per deferred blob hash before handing reclamation off to
/// offline startup/background CAS recovery.
pub const MAX_BLOB_CLEANUP_RETRIES: u32 = 5;

/// Structured outcome of a post-commit CAS blob garbage collection attempt.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PostCommitGcReport {
    pub reclaimed_blobs: usize,
    pub deferred_blobs: usize,
    pub cleanup_warning: Option<String>,
}

/// Structured outcome of a bounded deferred-cleanup retry pass (cleanup-only, never replaying
/// business deletes or oplog rows).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingBlobCleanupRetryReport {
    pub attempted: usize,
    pub reclaimed: usize,
    pub skipped_re_referenced: usize,
    pub skipped_protected: usize,
    pub failed: usize,
    pub exhausted: usize,
    pub remaining_pending: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingCleanupEntry {
    pub attempts: u32,
    pub last_error: String,
}

/// Bounded in-memory queue of blob hashes whose post-commit GC failed and awaits retry.
#[derive(Debug, Default)]
pub(crate) struct PendingBlobCleanupQueue {
    entries: BTreeMap<String, PendingCleanupEntry>,
    overflow_dropped: usize,
}

impl PendingBlobCleanupQueue {
    pub(crate) fn record_deferred(&mut self, hash: String, error: String) {
        if let Some(entry) = self.entries.get_mut(&hash) {
            entry.last_error = error;
            return;
        }
        if self.entries.len() >= MAX_PENDING_BLOB_CLEANUP_ENTRIES {
            self.overflow_dropped = self.overflow_dropped.saturating_add(1);
            return;
        }
        self.entries.insert(
            hash,
            PendingCleanupEntry {
                attempts: 0,
                last_error: error,
            },
        );
    }

    pub(crate) fn snapshot_candidates(&self) -> Vec<(String, u32)> {
        self.entries
            .iter()
            .map(|(hash, entry)| (hash.clone(), entry.attempts))
            .collect()
    }

    pub(crate) fn remove(&mut self, hash: &str) {
        self.entries.remove(hash);
    }

    /// Records a retry failure for `hash`, returning `true` when the hash reached
    /// [`MAX_BLOB_CLEANUP_RETRIES`] and was retired from hot retries.
    pub(crate) fn record_retry_failure(&mut self, hash: &str, error: String) -> bool {
        let Some(entry) = self.entries.get_mut(hash) else {
            return false;
        };
        entry.attempts = entry.attempts.saturating_add(1);
        entry.last_error = error;
        if entry.attempts >= MAX_BLOB_CLEANUP_RETRIES {
            self.entries.remove(hash);
            true
        } else {
            false
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn contains(&self, hash: &str) -> bool {
        self.entries.contains_key(hash)
    }

    pub(crate) fn attempts_for(&self, hash: &str) -> Option<u32> {
        self.entries.get(hash).map(|e| e.attempts)
    }
}

/// Lifecycle checkpoints exposed for deterministic fault injection in storage and engine tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageFaultStage {
    /// Fired immediately before classifying a SQLite `tx.commit()` outcome.
    AtCommitBoundary,
    /// Fired after SQLite commit and before running post-commit GC reference queries.
    BeforeGcRefQuery,
    /// Fired after GC confirmed a blob is unreferenced and immediately before unlinking it.
    BeforeGcUnlink,
}

/// Callback type used to inject deterministic storage faults during integration verification.
pub type StorageFaultHook =
    Arc<dyn Fn(StorageFaultStage) -> Result<(), StorageError> + Send + Sync>;

/// Classifies a SQLite `tx.commit()` error into either a confirmed rollback
/// ([`StorageError::Database`]) or an uncertain durability boundary
/// ([`StorageError::CommitUncertain`]).
pub(crate) fn classify_commit_error(op: &str, err: rusqlite::Error) -> StorageError {
    let uncertain = matches!(
        err.sqlite_error_code(),
        Some(
            rusqlite::ErrorCode::SystemIoFailure
                | rusqlite::ErrorCode::DiskFull
                | rusqlite::ErrorCode::DatabaseCorrupt
                | rusqlite::ErrorCode::InternalMalfunction
        )
    );
    if uncertain {
        StorageError::commit_uncertain(format!("{op} commit outcome uncertain: {err}"))
    } else {
        StorageError::database(format!("{op} commit: {err}"))
    }
}
