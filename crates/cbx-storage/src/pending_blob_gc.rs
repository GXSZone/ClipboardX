//! Bounded post-commit CAS blob cleanup queue, commit-error classification, and retry reporting.
//!
//! Keeps post-commit blob garbage collection strictly isolated from already-committed SQLite
//! transactions so transient GC lock timeouts, reference-query failures, or unlink errors never
//! flip a committed mutation back into a rollback error.

use std::collections::BTreeMap;
use std::sync::Arc;

use cbx_domain::StorageError;
use rusqlite::params;

use crate::history_maintenance::GC_BLOB_REFERENCED_EXISTS_SQL;
use crate::history_repo::HistoryStore;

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

impl HistoryStore {
    #[cfg(test)]
    pub(crate) fn gc_blob_if_unreferenced(&self, hash: &str) -> Result<(), StorageError> {
        let report = self.gc_blobs_post_commit([hash]);
        if let Some(warning) = report.cleanup_warning {
            return Err(StorageError::blob_io(warning));
        }
        Ok(())
    }

    /// Reclaims candidate CAS blob hashes strictly after an authoritative SQLite commit.
    ///
    /// Acquires locks in the strict global acyclic order:
    /// `L0(.gc.lock SH) -> L1(shard.lock EX) -> L2(SQLite conn read)`.
    /// Lock timeouts, reference-query failures, and file unlink errors are isolated from the
    /// already-committed transaction: affected hashes are recorded in the bounded deferred cleanup
    /// queue and surfaced via [`PostCommitGcReport::cleanup_warning`] instead of returning `Err`.
    pub(crate) fn gc_blobs_post_commit<I, S>(&self, hashes: I) -> PostCommitGcReport
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let candidates: Vec<String> = hashes
            .into_iter()
            .map(|h| h.as_ref().to_owned())
            .filter(|h| !h.is_empty())
            .collect();
        if candidates.is_empty() {
            return PostCommitGcReport::default();
        }

        let mut report = PostCommitGcReport::default();
        let _lifecycle_lease = match self.blobs().lock_blob_lifecycle_shared() {
            Ok(lease) => lease,
            Err(err) => {
                self.defer_all_blob_cleanups(&candidates, &err.to_string(), &mut report);
                return report;
            }
        };
        if let Err(err) = self.check_fault_stage(StorageFaultStage::BeforeGcRefQuery) {
            self.defer_all_blob_cleanups(&candidates, &err.to_string(), &mut report);
            return report;
        }

        let mut warnings = Vec::new();
        for hash in candidates {
            let _shard_ex_lease = match self.blobs().try_lock_shard_exclusive(&hash) {
                Ok(Some(lease)) => lease,
                Ok(None) => continue,
                Err(err) => {
                    let msg = err.to_string();
                    self.record_deferred_blob_cleanup(hash, msg.clone());
                    report.deferred_blobs += 1;
                    warnings.push(msg);
                    continue;
                }
            };

            let referenced = {
                let conn = match self.lock_conn() {
                    Ok(conn) => conn,
                    Err(err) => {
                        let msg = err.to_string();
                        self.record_deferred_blob_cleanup(hash, msg.clone());
                        report.deferred_blobs += 1;
                        warnings.push(msg);
                        continue;
                    }
                };
                match conn
                    .prepare_cached(GC_BLOB_REFERENCED_EXISTS_SQL)
                    .and_then(|mut stmt| {
                        stmt.query_row(params![hash.as_str()], |r| r.get::<_, bool>(0))
                    }) {
                    Ok(referenced) => referenced,
                    Err(err) => {
                        let msg = format!("gc ref check failed for {hash}: {err}");
                        self.record_deferred_blob_cleanup(hash, msg.clone());
                        report.deferred_blobs += 1;
                        warnings.push(msg);
                        continue;
                    }
                }
            };

            if referenced {
                self.blobs()
                    .mark_blobs_committed(std::slice::from_ref(&hash));
                continue;
            }
            if self.blobs().is_blob_pending(&hash) || self.blobs().is_blob_read_leased(&hash) {
                continue;
            }

            let unlink_res = self
                .check_fault_stage(StorageFaultStage::BeforeGcUnlink)
                .and_then(|()| {
                    #[cfg(feature = "fault-injection")]
                    {
                        let detail = format!("blob={hash}");
                        cbx_config::fault_point::notify_and_park_if_armed(
                            "during_gc_unlink",
                            &detail,
                        );
                    }
                    self.blobs().remove_if_exists(&hash)
                });
            match unlink_res {
                Ok(()) => report.reclaimed_blobs += 1,
                Err(err) => {
                    let msg = err.to_string();
                    self.record_deferred_blob_cleanup(hash, msg.clone());
                    report.deferred_blobs += 1;
                    warnings.push(msg);
                }
            }
        }

        if !warnings.is_empty() {
            let summary = warnings.join("; ");
            tracing::warn!(
                deferred_blobs = report.deferred_blobs,
                warning = %summary,
                "post-commit CAS blob cleanup deferred; authoritative transaction remains committed"
            );
            report.cleanup_warning = Some(summary);
        }
        report
    }

    fn defer_all_blob_cleanups(
        &self,
        candidates: &[String],
        reason: &str,
        report: &mut PostCommitGcReport,
    ) {
        for hash in candidates {
            self.record_deferred_blob_cleanup(hash.clone(), reason.to_owned());
        }
        report.deferred_blobs += candidates.len();
        report.cleanup_warning = Some(reason.to_owned());
        tracing::warn!(
            deferred_blobs = candidates.len(),
            warning = %reason,
            "post-commit CAS blob cleanup deferred; authoritative transaction remains committed"
        );
    }

    fn record_deferred_blob_cleanup(&self, hash: String, reason: String) {
        if let Ok(mut queue) = self.pending_blob_cleanups().lock() {
            queue.record_deferred(hash, reason);
        }
    }

    pub(crate) fn retry_pending_blob_cleanups_impl(&self) -> PendingBlobCleanupRetryReport {
        let candidates = match self.pending_blob_cleanups().lock() {
            Ok(queue) => queue.snapshot_candidates(),
            Err(_) => return PendingBlobCleanupRetryReport::default(),
        };
        if candidates.is_empty() {
            return PendingBlobCleanupRetryReport::default();
        }

        let mut report = PendingBlobCleanupRetryReport {
            attempted: candidates.len(),
            ..PendingBlobCleanupRetryReport::default()
        };

        let _lifecycle_lease = match self.blobs().lock_blob_lifecycle_shared() {
            Ok(lease) => lease,
            Err(err) => {
                self.record_retry_failure_all(&candidates, &err.to_string(), &mut report);
                return report;
            }
        };
        if let Err(err) = self.check_fault_stage(StorageFaultStage::BeforeGcRefQuery) {
            self.record_retry_failure_all(&candidates, &err.to_string(), &mut report);
            return report;
        }

        for (hash, _) in candidates {
            let _shard_ex_lease = match self.blobs().try_lock_shard_exclusive(&hash) {
                Ok(Some(lease)) => lease,
                Ok(None) => {
                    report.skipped_protected += 1;
                    continue;
                }
                Err(err) => {
                    self.record_retry_failure_one(&hash, err.to_string(), &mut report);
                    continue;
                }
            };

            let referenced = {
                let conn = match self.lock_conn() {
                    Ok(conn) => conn,
                    Err(err) => {
                        self.record_retry_failure_one(&hash, err.to_string(), &mut report);
                        continue;
                    }
                };
                match conn
                    .prepare_cached(GC_BLOB_REFERENCED_EXISTS_SQL)
                    .and_then(|mut stmt| {
                        stmt.query_row(params![hash.as_str()], |r| r.get::<_, bool>(0))
                    }) {
                    Ok(referenced) => referenced,
                    Err(err) => {
                        self.record_retry_failure_one(
                            &hash,
                            format!("gc retry ref check failed: {err}"),
                            &mut report,
                        );
                        continue;
                    }
                }
            };

            if referenced {
                self.blobs()
                    .mark_blobs_committed(std::slice::from_ref(&hash));
                if let Ok(mut queue) = self.pending_blob_cleanups().lock() {
                    queue.remove(&hash);
                }
                report.skipped_re_referenced += 1;
                continue;
            }
            if self.blobs().is_blob_pending(&hash) || self.blobs().is_blob_read_leased(&hash) {
                report.skipped_protected += 1;
                continue;
            }

            let unlink_res = self
                .check_fault_stage(StorageFaultStage::BeforeGcUnlink)
                .and_then(|()| {
                    #[cfg(feature = "fault-injection")]
                    {
                        let detail = format!("blob={hash}");
                        cbx_config::fault_point::notify_and_park_if_armed(
                            "during_gc_unlink",
                            &detail,
                        );
                    }
                    self.blobs().remove_if_exists(&hash)
                });
            match unlink_res {
                Ok(()) => {
                    if let Ok(mut queue) = self.pending_blob_cleanups().lock() {
                        queue.remove(&hash);
                    }
                    report.reclaimed += 1;
                }
                Err(err) => {
                    self.record_retry_failure_one(&hash, err.to_string(), &mut report);
                }
            }
        }

        report.remaining_pending = self.pending_blob_cleanup_count();
        report
    }

    fn record_retry_failure_all(
        &self,
        candidates: &[(String, u32)],
        reason: &str,
        report: &mut PendingBlobCleanupRetryReport,
    ) {
        for (hash, _) in candidates {
            self.record_retry_failure_one(hash, reason.to_owned(), report);
        }
        report.remaining_pending = self.pending_blob_cleanup_count();
    }

    fn record_retry_failure_one(
        &self,
        hash: &str,
        reason: String,
        report: &mut PendingBlobCleanupRetryReport,
    ) {
        report.failed += 1;
        if let Ok(mut queue) = self.pending_blob_cleanups().lock()
            && queue.record_retry_failure(hash, reason)
        {
            report.exhausted += 1;
        }
    }
}
