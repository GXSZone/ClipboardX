//! Crash-recovery scanning and CAS reference auditing for `blobs/` artifacts.
//!
//! Coordinates with SQLite authoritative references, cross-process `.gc.lock`, staging `.pending`
//! markers, and in-process read leases so crashed temporary files and unreferenced blobs are
//! reclaimed safely without crossing symlinks, NTFS junctions, foreign directories, or ambiguous
//! staging states.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use cbx_config::fs_atomic::{
    EntryAgeStatus, PathOwnershipError, SweepStatus, TempFileActivity, evaluate_entry_age,
    is_valid_blob_hash_hex, is_valid_hex_shard_name, parse_cas_blob_temp_filename,
    probe_temp_file_inactive, verify_real_child_directory, verify_real_child_file,
    verify_real_directory,
};
use cbx_domain::StorageError;

use crate::history_repo::RetentionRepo;

const DEFAULT_PENDING_GRACE: Duration = Duration::from_secs(600);

/// Completeness status reported by a CAS crash-recovery pass.
pub type CasRecoveryStatus = SweepStatus;

/// Structured outcome of a crash-recovery scan and CAS reference audit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CasRecoveryReport {
    /// Whether recovery completed cleanly, left ambiguous/redirected entries untouched, or failed
    /// root validation before deleting any artifacts.
    pub status: CasRecoveryStatus,
    /// Total distinct CAS blob hashes referenced by `clip_items.thumb_ref` and `item_formats.blob_hash`.
    pub referenced_blobs: usize,
    /// Distinct referenced hashes that are missing on disk (expected to be empty).
    pub dangling_refs: Vec<String>,
    /// Number of verified crash-orphaned CAS shard temp files removed under `blobs_dir/<2-hex>/`.
    pub removed_temp_files: usize,
    /// Number of committed or expired verified `.pending` markers removed under `blobs_dir/.pending`.
    pub removed_stale_pending_markers: usize,
    /// Number of unreferenced, non-pending, non-read-leased `.blob` files removed.
    pub removed_orphan_blobs: usize,
    /// Number of unreferenced `.blob` files skipped because an in-process read lease is active.
    pub skipped_read_leased_blobs: usize,
    /// Number of unreferenced `.blob` files skipped because a fresh or uncertain `.pending` marker exists.
    pub skipped_pending_blobs: usize,
    /// Number of unknown/non-owned files or directories preserved untouched (non-hex shards,
    /// mismatched hash prefixes, invalid lengths, unknown pending markers, foreign temp files).
    pub skipped_unknown_entries: usize,
    /// Number of entries or directories skipped due to symlink/junction redirection or mid-scan swap.
    pub skipped_redirected_entries: usize,
    /// Number of shard temp files skipped because an active writer holds an exclusive lock.
    pub skipped_active_writers: usize,
    /// Number of entries skipped because their modification timestamp is in the future (clock skew).
    pub skipped_clock_skew_entries: usize,
    /// `true` when `.pending` could not be audited completely (unreadable, redirected, or contains
    /// unowned markers), causing orphan `.blob` deletion to halt conservatively.
    pub skipped_unprotected_orphan_scan: bool,
    /// Number of directory enumeration, metadata, or unlink I/O errors encountered during scanning.
    pub io_errors: usize,
}

impl RetentionRepo<'_> {
    /// Audits all SQLite CAS blob references against disk and reclaims verified crash-orphaned
    /// shard `.tmp` files, stale `.pending` markers, and unreferenced `.blob` payloads older than
    /// `min_age`.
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
        self.recover_cas_artifacts_with_clock_and_hook(
            blobs_dir,
            SystemTime::now(),
            min_age,
            pending_grace,
            |_| {},
        )
    }

    /// Deterministic variant of [`Self::recover_cas_artifacts_with_pending_grace`] accepting an
    /// explicit reference clock and a pre-removal hook for verifying clock-skew defenses and
    /// mid-scan path replacement protection.
    pub fn recover_cas_artifacts_with_clock_and_hook(
        &self,
        blobs_dir: &Path,
        now: SystemTime,
        min_age: Duration,
        pending_grace: Duration,
        mut on_before_remove: impl FnMut(&Path),
    ) -> Result<CasRecoveryReport, StorageError> {
        let mut report = CasRecoveryReport::default();

        // Validate the CAS root itself before opening locks or enumerating entries so a redirected
        // blobs root never touches external directories.
        let blobs_canon = match verify_real_directory(blobs_dir) {
            Ok(canon) => canon,
            Err(PathOwnershipError::NotFound) => return Ok(report),
            Err(PathOwnershipError::Redirected) => {
                report.status = CasRecoveryStatus::Failed;
                report.skipped_redirected_entries += 1;
                report.skipped_unprotected_orphan_scan = true;
                return Ok(report);
            }
            Err(PathOwnershipError::NotExpectedType | PathOwnershipError::IoError) => {
                report.status = CasRecoveryStatus::Failed;
                report.io_errors += 1;
                report.skipped_unprotected_orphan_scan = true;
                return Ok(report);
            }
        };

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

        // 1. Audit `.pending` markers fail-safely before evaluating any orphan `.blob` files.
        // Any unreadable, redirected, or unowned `.pending` state halts orphan `.blob` deletion so
        // an uncertain staging state is never mistaken for unprotected orphans.
        let pending_dir = blobs_dir.join(".pending");
        let mut active_pending_hashes = HashSet::new();
        let mut pending_safe_for_orphan_gc = true;

        match verify_real_child_directory(&pending_dir, &blobs_canon) {
            Err(PathOwnershipError::NotFound) => {}
            Err(PathOwnershipError::Redirected | PathOwnershipError::NotExpectedType) => {
                pending_safe_for_orphan_gc = false;
                report.skipped_redirected_entries += 1;
                report.skipped_unprotected_orphan_scan = true;
            }
            Err(PathOwnershipError::IoError) => {
                pending_safe_for_orphan_gc = false;
                report.io_errors += 1;
                report.skipped_unprotected_orphan_scan = true;
            }
            Ok(pending_canon) => match fs::read_dir(&pending_dir) {
                Err(_) => {
                    pending_safe_for_orphan_gc = false;
                    report.io_errors += 1;
                    report.skipped_unprotected_orphan_scan = true;
                }
                Ok(entries) => {
                    for entry_res in entries {
                        let Ok(entry) = entry_res else {
                            pending_safe_for_orphan_gc = false;
                            report.io_errors += 1;
                            report.skipped_unprotected_orphan_scan = true;
                            continue;
                        };
                        let path = entry.path();
                        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                            pending_safe_for_orphan_gc = false;
                            report.skipped_unknown_entries += 1;
                            report.skipped_unprotected_orphan_scan = true;
                            continue;
                        };
                        let Some(hash) = file_name.strip_suffix(".pending") else {
                            pending_safe_for_orphan_gc = false;
                            report.skipped_unknown_entries += 1;
                            report.skipped_unprotected_orphan_scan = true;
                            continue;
                        };
                        if !is_valid_blob_hash_hex(hash) {
                            pending_safe_for_orphan_gc = false;
                            report.skipped_unknown_entries += 1;
                            report.skipped_unprotected_orphan_scan = true;
                            continue;
                        }

                        let meta = match verify_real_child_file(&path, &pending_canon) {
                            Ok(meta) => meta,
                            Err(PathOwnershipError::NotFound) => continue,
                            Err(
                                PathOwnershipError::Redirected
                                | PathOwnershipError::NotExpectedType,
                            ) => {
                                pending_safe_for_orphan_gc = false;
                                report.skipped_redirected_entries += 1;
                                report.skipped_unprotected_orphan_scan = true;
                                active_pending_hashes.insert(hash.to_owned());
                                continue;
                            }
                            Err(PathOwnershipError::IoError) => {
                                pending_safe_for_orphan_gc = false;
                                report.io_errors += 1;
                                report.skipped_unprotected_orphan_scan = true;
                                active_pending_hashes.insert(hash.to_owned());
                                continue;
                            }
                        };

                        let committed = live_refs.contains(hash);
                        let should_remove = if committed {
                            true
                        } else {
                            match evaluate_entry_age(&meta, now, pending_grace) {
                                EntryAgeStatus::Expired => true,
                                EntryAgeStatus::Fresh => {
                                    active_pending_hashes.insert(hash.to_owned());
                                    false
                                }
                                EntryAgeStatus::ClockSkewOrFuture => {
                                    report.skipped_clock_skew_entries += 1;
                                    active_pending_hashes.insert(hash.to_owned());
                                    false
                                }
                                EntryAgeStatus::MetadataUnreadable => {
                                    pending_safe_for_orphan_gc = false;
                                    report.io_errors += 1;
                                    report.skipped_unprotected_orphan_scan = true;
                                    active_pending_hashes.insert(hash.to_owned());
                                    false
                                }
                            }
                        };

                        if should_remove {
                            on_before_remove(&path);
                            if !verify_parent_unchanged(&pending_dir, &blobs_canon, &pending_canon)
                            {
                                pending_safe_for_orphan_gc = false;
                                report.skipped_redirected_entries += 1;
                                report.skipped_unprotected_orphan_scan = true;
                                break;
                            }
                            if verify_real_child_file(&path, &pending_canon).is_err() {
                                report.skipped_redirected_entries += 1;
                                continue;
                            }
                            match fs::remove_file(&path) {
                                Ok(()) => report.removed_stale_pending_markers += 1,
                                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                                Err(_) => {
                                    report.io_errors += 1;
                                    active_pending_hashes.insert(hash.to_owned());
                                }
                            }
                        }
                    }
                }
            },
        }

        // 2. Scan canonical 2-hex shard directories under `blobs_dir`.
        // Files placed directly in `blobs_dir` root (other than `.gc.lock` and `.pending`) and
        // non-2-hex directories are never owned CAS artifacts and are always preserved untouched.
        let shards = match fs::read_dir(blobs_dir) {
            Ok(shards) => shards,
            Err(_) => {
                report.status = CasRecoveryStatus::Failed;
                report.io_errors += 1;
                drop(conn);
                return Ok(report);
            }
        };

        for shard_res in shards {
            let Ok(shard) = shard_res else {
                report.io_errors += 1;
                continue;
            };
            let shard_path = shard.path();
            let Some(shard_name) = shard_path.file_name().and_then(|n| n.to_str()) else {
                report.skipped_unknown_entries += 1;
                continue;
            };
            if shard_name == ".pending" || shard_name == ".gc.lock" {
                continue;
            }
            if !is_valid_hex_shard_name(shard_name) {
                report.skipped_unknown_entries += 1;
                continue;
            }

            let shard_canon = match verify_real_child_directory(&shard_path, &blobs_canon) {
                Ok(canon) => canon,
                Err(PathOwnershipError::NotFound) => continue,
                Err(PathOwnershipError::Redirected | PathOwnershipError::NotExpectedType) => {
                    report.skipped_redirected_entries += 1;
                    continue;
                }
                Err(PathOwnershipError::IoError) => {
                    report.io_errors += 1;
                    continue;
                }
            };

            let entries = match fs::read_dir(&shard_path) {
                Ok(entries) => entries,
                Err(_) => {
                    report.io_errors += 1;
                    continue;
                }
            };

            for entry_res in entries {
                let Ok(entry) = entry_res else {
                    report.io_errors += 1;
                    continue;
                };
                let path = entry.path();
                let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                    report.skipped_unknown_entries += 1;
                    continue;
                };

                // Case A: CAS shard atomic temp file `.<64-lower-hex>.blob.<pid>.<seq>.tmp`.
                if file_name.starts_with('.') && file_name.ends_with(".tmp") {
                    if parse_cas_blob_temp_filename(file_name, shard_name).is_none() {
                        report.skipped_unknown_entries += 1;
                        continue;
                    }
                    let meta = match verify_real_child_file(&path, &shard_canon) {
                        Ok(meta) => meta,
                        Err(PathOwnershipError::NotFound) => continue,
                        Err(
                            PathOwnershipError::Redirected | PathOwnershipError::NotExpectedType,
                        ) => {
                            report.skipped_redirected_entries += 1;
                            continue;
                        }
                        Err(PathOwnershipError::IoError) => {
                            report.io_errors += 1;
                            continue;
                        }
                    };
                    match evaluate_entry_age(&meta, now, min_age) {
                        EntryAgeStatus::Expired => {}
                        EntryAgeStatus::Fresh => continue,
                        EntryAgeStatus::ClockSkewOrFuture => {
                            report.skipped_clock_skew_entries += 1;
                            continue;
                        }
                        EntryAgeStatus::MetadataUnreadable => {
                            report.io_errors += 1;
                            continue;
                        }
                    }
                    match probe_temp_file_inactive(&path) {
                        TempFileActivity::Inactive => {}
                        TempFileActivity::ActiveWriter => {
                            report.skipped_active_writers += 1;
                            continue;
                        }
                        TempFileActivity::Disappeared => continue,
                        TempFileActivity::IoError => {
                            report.io_errors += 1;
                            continue;
                        }
                    }
                    on_before_remove(&path);
                    if !verify_parent_unchanged(&shard_path, &blobs_canon, &shard_canon) {
                        report.skipped_redirected_entries += 1;
                        break;
                    }
                    if verify_real_child_file(&path, &shard_canon).is_err() {
                        report.skipped_redirected_entries += 1;
                        continue;
                    }
                    match fs::remove_file(&path) {
                        Ok(()) => report.removed_temp_files += 1,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(_) => report.io_errors += 1,
                    }
                    continue;
                }

                // Case B: CAS content-addressed payload `<64-lower-hex>.blob` matching shard prefix.
                let Some(hash) = file_name.strip_suffix(".blob") else {
                    report.skipped_unknown_entries += 1;
                    continue;
                };
                if !is_valid_blob_hash_hex(hash) || !hash.starts_with(shard_name) {
                    report.skipped_unknown_entries += 1;
                    continue;
                }

                let meta = match verify_real_child_file(&path, &shard_canon) {
                    Ok(meta) => meta,
                    Err(PathOwnershipError::NotFound) => continue,
                    Err(PathOwnershipError::Redirected | PathOwnershipError::NotExpectedType) => {
                        report.skipped_redirected_entries += 1;
                        continue;
                    }
                    Err(PathOwnershipError::IoError) => {
                        report.io_errors += 1;
                        continue;
                    }
                };

                if live_refs.contains(hash) {
                    self.0.blobs().mark_blobs_committed(&[hash.to_owned()]);
                    continue;
                }

                if !pending_safe_for_orphan_gc {
                    report.skipped_pending_blobs += 1;
                    continue;
                }

                match evaluate_entry_age(&meta, now, min_age) {
                    EntryAgeStatus::Expired => {}
                    EntryAgeStatus::Fresh => continue,
                    EntryAgeStatus::ClockSkewOrFuture => {
                        report.skipped_clock_skew_entries += 1;
                        continue;
                    }
                    EntryAgeStatus::MetadataUnreadable => {
                        report.io_errors += 1;
                        continue;
                    }
                }

                if active_pending_hashes.contains(hash) {
                    report.skipped_pending_blobs += 1;
                    continue;
                }
                if self.0.blobs().is_blob_read_leased(hash) {
                    report.skipped_read_leased_blobs += 1;
                    continue;
                }

                on_before_remove(&path);
                if !verify_parent_unchanged(&shard_path, &blobs_canon, &shard_canon) {
                    report.skipped_redirected_entries += 1;
                    break;
                }
                if verify_real_child_file(&path, &shard_canon).is_err() {
                    report.skipped_redirected_entries += 1;
                    continue;
                }

                match fs::remove_file(&path) {
                    Ok(()) => report.removed_orphan_blobs += 1,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => report.io_errors += 1,
                }
            }
        }

        if report.skipped_unprotected_orphan_scan
            || report.skipped_redirected_entries > 0
            || report.skipped_clock_skew_entries > 0
            || report.io_errors > 0
        {
            report.status = CasRecoveryStatus::Incomplete;
        }
        drop(conn);
        Ok(report)
    }
}

fn verify_parent_unchanged(
    child_dir: &Path,
    expected_root_canon: &Path,
    expected_child_canon: &Path,
) -> bool {
    match verify_real_child_directory(child_dir, expected_root_canon) {
        Ok(current) => current == expected_child_canon,
        Err(_) => false,
    }
}
