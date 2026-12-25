//! Crash-recovery scanning and CAS reference auditing for `blobs/` artifacts.
//!
//! Coordinates with SQLite authoritative references, cross-process `.gc.lock`, staging `.pending`
//! markers, and in-process read leases so crashed temporary files and unreferenced blobs are
//! reclaimed safely without touching active or in-flight payloads.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use cbx_domain::StorageError;

use crate::history_repo::RetentionRepo;

const DEFAULT_PENDING_GRACE: Duration = Duration::from_secs(600);

/// Structured outcome of a crash-recovery scan and CAS reference audit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CasRecoveryReport {
    /// Total distinct CAS blob hashes referenced by `clip_items.thumb_ref` and `item_formats.blob_hash`.
    pub referenced_blobs: usize,
    /// Distinct referenced hashes that are missing on disk (expected to be empty).
    pub dangling_refs: Vec<String>,
    /// Number of crash-orphaned `.*.tmp` files removed under `blobs_dir`.
    pub removed_temp_files: usize,
    /// Number of committed or expired `.pending` markers removed under `blobs_dir/.pending`.
    pub removed_stale_pending_markers: usize,
    /// Number of unreferenced, non-pending, non-read-leased `.blob` files removed.
    pub removed_orphan_blobs: usize,
    /// Number of unreferenced `.blob` files skipped because an in-process read lease is active.
    pub skipped_read_leased_blobs: usize,
    /// Number of unreferenced `.blob` files skipped because a fresh `.pending` marker exists.
    pub skipped_pending_blobs: usize,
}

impl RetentionRepo<'_> {
    /// Audits all SQLite CAS blob references against disk and reclaims crash-orphaned `.tmp`
    /// files, stale `.pending` markers, and unreferenced `.blob` payloads older than `min_age`.
    pub fn recover_cas_artifacts(
        &self,
        blobs_dir: &Path,
        min_age: Duration,
    ) -> Result<CasRecoveryReport, StorageError> {
        self.recover_cas_artifacts_with_pending_grace(blobs_dir, min_age, DEFAULT_PENDING_GRACE)
    }

    /// Variant of [`Self::recover_cas_artifacts`] allowing an explicit pending-marker grace
    /// window for deterministic crash-recovery verification.
    pub fn recover_cas_artifacts_with_pending_grace(
        &self,
        blobs_dir: &Path,
        min_age: Duration,
        pending_grace: Duration,
    ) -> Result<CasRecoveryReport, StorageError> {
        let mut report = CasRecoveryReport::default();
        if !blobs_dir.is_dir() {
            return Ok(report);
        }
        let now = SystemTime::now();

        // Hold both SQLite connection lock and cross-process CAS lifecycle lock so concurrent
        // writers or GC cannot race with reference auditing or artifact cleanup.
        let conn = self.lock_conn()?;
        let mut live_refs = HashSet::new();
        for sql in [
            "SELECT thumb_ref FROM clip_items WHERE thumb_ref IS NOT NULL",
            "SELECT blob_hash FROM item_formats WHERE blob_hash IS NOT NULL",
        ] {
            let mut stmt = conn.prepare(sql).map_err(|err| {
                StorageError::database(format!("recover_cas_artifacts prepare: {err}"))
            })?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|err| {
                    StorageError::database(format!("recover_cas_artifacts query: {err}"))
                })?;
            for row in rows {
                let hash = row.map_err(|err| StorageError::database(err.to_string()))?;
                if !hash.is_empty() {
                    live_refs.insert(hash.to_ascii_lowercase());
                }
            }
        }

        let _lifecycle_lease = self.0.blobs().lock_blob_lifecycle()?;

        report.referenced_blobs = live_refs.len();
        for hash in &live_refs {
            if !self.0.blobs().exists(hash) {
                report.dangling_refs.push(hash.clone());
            }
        }
        report.dangling_refs.sort();

        // 1. Clean stale temporary files directly under blobs_dir and inside shard directories.
        report.removed_temp_files += sweep_temp_files_in_dir(blobs_dir, now, min_age);

        // 2. Clean committed or expired `.pending` markers before evaluating orphan blobs.
        let pending_dir = blobs_dir.join(".pending");
        let mut active_pending_hashes = HashSet::new();
        if pending_dir.is_dir()
            && let Ok(entries) = fs::read_dir(&pending_dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("pending") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let hash = stem.to_ascii_lowercase();
                let age = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|mtime| now.duration_since(mtime).ok())
                    .unwrap_or(Duration::ZERO);
                if live_refs.contains(&hash) || age >= pending_grace {
                    if fs::remove_file(&path).is_ok() {
                        report.removed_stale_pending_markers += 1;
                    }
                } else {
                    active_pending_hashes.insert(hash);
                }
            }
        }

        // 3. Scan 2-hex shard directories for stale `.tmp` files and unreferenced `.blob` files.
        let Ok(shards) = fs::read_dir(blobs_dir) else {
            drop(conn);
            return Ok(report);
        };
        for shard in shards.flatten() {
            let shard_path = shard.path();
            if !shard_path.is_dir() {
                continue;
            }
            if shard_path.file_name().and_then(|n| n.to_str()) == Some(".pending") {
                continue;
            }
            report.removed_temp_files += sweep_temp_files_in_dir(&shard_path, now, min_age);

            let Ok(entries) = fs::read_dir(&shard_path) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("blob") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if stem.len() != 64 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let hash = stem.to_ascii_lowercase();
                if live_refs.contains(&hash) {
                    self.0
                        .blobs()
                        .mark_blobs_committed(std::slice::from_ref(&hash));
                    continue;
                }
                let age = meta
                    .modified()
                    .ok()
                    .and_then(|mtime| now.duration_since(mtime).ok())
                    .unwrap_or(Duration::ZERO);
                if age < min_age {
                    continue;
                }
                if active_pending_hashes.contains(&hash) {
                    report.skipped_pending_blobs += 1;
                    continue;
                }
                if self.0.blobs().is_blob_read_leased(&hash) {
                    report.skipped_read_leased_blobs += 1;
                    continue;
                }
                if fs::remove_file(&path).is_ok() {
                    report.removed_orphan_blobs += 1;
                }
            }
        }
        drop(conn);
        Ok(report)
    }
}

fn sweep_temp_files_in_dir(dir: &Path, now: SystemTime, min_age: Duration) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !(name.starts_with('.') && name.ends_with(".tmp")) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|mtime| now.duration_since(mtime).ok())
            .unwrap_or(Duration::ZERO);
        if age < min_age {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
