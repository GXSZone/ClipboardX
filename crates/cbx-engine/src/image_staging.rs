//! Managed LRU staging directory for dual-channel image paste, materializing deterministic
//! `.png` files by content hash so file-manager `Ctrl+V` / `Cmd+V` operations find a live
//! on-disk file while enforcing strict file-count and total-byte budgets.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cbx_domain::{ClipboardXError, StorageError};
use cbx_storage::sha256_hex;

/// Maximum number of staged `.png` files retained in `paste_staging/` during pruning.
pub const DEFAULT_IMAGE_STAGING_MAX_FILES: usize = 32;
/// Maximum cumulative byte budget for `paste_staging/` (`128 MiB`).
pub const DEFAULT_IMAGE_STAGING_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// Minimum age (`10 minutes`) before an existing staged `.png` is eligible for budget eviction,
/// preventing premature deletion while a user is actively pasting into file managers.
pub const DEFAULT_IMAGE_STAGING_MIN_AGE_SECS: u64 = 600;

const STAGED_FILE_PREFIX: &str = "clipboardx-";
const STAGED_FILE_SUFFIX: &str = ".png";

fn refresh_staged_file_mtime(path: &Path) -> std::io::Result<()> {
    let file = fs::File::options().write(true).open(path)?;
    file.set_modified(SystemTime::now())
}

/// Pure-safe managed directory helper staging PNG payloads for dual-channel clipboard paste.
pub struct ImagePasteStaging;

impl ImagePasteStaging {
    /// Materializes `png_bytes` under `staging_dir/clipboardx-<hash16>.png` via an atomic
    /// temporary file rename, reusing existing non-empty files with matching hash while
    /// refreshing their modification timestamp so immediate budget pruning cannot evict them.
    pub fn stage_png(staging_dir: &Path, png_bytes: &[u8]) -> Result<PathBuf, ClipboardXError> {
        if png_bytes.is_empty() {
            return Err(ClipboardXError::validation(
                "cannot stage empty PNG bytes for dual-channel paste".to_owned(),
            ));
        }
        fs::create_dir_all(staging_dir).map_err(|err| {
            ClipboardXError::Storage(StorageError::blob_io(format!(
                "create image paste staging directory failed: {err}"
            )))
        })?;

        let full_hash = sha256_hex(png_bytes);
        let short_hash = full_hash.get(..16).unwrap_or(&full_hash);
        let file_name = format!("{STAGED_FILE_PREFIX}{short_hash}{STAGED_FILE_SUFFIX}");
        let target_path = staging_dir.join(file_name);

        if let Ok(meta) = fs::metadata(&target_path)
            && meta.is_file()
            && meta.len() == png_bytes.len() as u64
            && refresh_staged_file_mtime(&target_path).is_ok()
        {
            return Ok(target_path);
        }

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = staging_dir.join(format!(
            ".{STAGED_FILE_PREFIX}{short_hash}-{}-{nanos}.tmp",
            std::process::id()
        ));

        fs::write(&tmp_path, png_bytes).map_err(|err| {
            ClipboardXError::Storage(StorageError::blob_io(format!(
                "write staged PNG temporary file failed: {err}"
            )))
        })?;

        if let Err(err) = fs::rename(&tmp_path, &target_path) {
            let _ = fs::remove_file(&tmp_path);
            if target_path.is_file() {
                let _ = refresh_staged_file_mtime(&target_path);
                return Ok(target_path);
            }
            return Err(ClipboardXError::Storage(StorageError::blob_io(format!(
                "commit staged PNG file failed: {err}"
            ))));
        }

        Ok(target_path)
    }

    /// Prunes older staged `.png` files when `staging_dir` exceeds `max_files` or
    /// `max_total_bytes`, preserving any file modified within `min_age_secs` so freshly
    /// copied images remain valid in file managers. Returns the number of deleted files.
    pub fn prune_budget(
        staging_dir: &Path,
        max_files: usize,
        max_total_bytes: u64,
        min_age_secs: u64,
    ) -> usize {
        let Ok(read_dir) = fs::read_dir(staging_dir) else {
            return 0;
        };
        let now = SystemTime::now();
        let min_age = Duration::from_secs(min_age_secs);

        struct StagedEntry {
            path: PathBuf,
            len: u64,
            modified: SystemTime,
            is_protected_recent: bool,
        }

        let mut entries = Vec::new();
        let mut removed = 0usize;

        for entry_res in read_dir {
            let Ok(entry) = entry_res else {
                continue;
            };
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // Clean up orphaned `.tmp` staging files older than `min_age`.
            if name.starts_with('.') && name.ends_with(".tmp") {
                let stale_tmp = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|m| now.duration_since(m).ok())
                    .is_none_or(|age| age >= min_age);
                if stale_tmp && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
                continue;
            }
            if !(name.starts_with(STAGED_FILE_PREFIX) && name.ends_with(STAGED_FILE_SUFFIX)) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            let is_protected_recent = now
                .duration_since(modified)
                .map(|age| age < min_age)
                .unwrap_or(true);
            entries.push(StagedEntry {
                path,
                len: meta.len(),
                modified,
                is_protected_recent,
            });
        }

        // Sort newest-first so we retain the most recently staged images within budget.
        entries.sort_by_key(|a| std::cmp::Reverse(a.modified));

        let mut kept_files = 0usize;
        let mut kept_bytes = 0u64;

        for item in entries {
            let within_count = kept_files < max_files;
            let within_bytes = kept_bytes.saturating_add(item.len) <= max_total_bytes;
            if (within_count && within_bytes) || item.is_protected_recent {
                kept_files += 1;
                kept_bytes = kept_bytes.saturating_add(item.len);
            } else if fs::remove_file(&item.path).is_ok() {
                removed += 1;
            }
        }

        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn stages_deterministic_png_reuses_identical_hash_and_protects_fresh_files_during_prune()
    -> TestResult {
        let dir = std::env::temp_dir().join(format!(
            "cbx_img_staging_unit_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;

        let png_a = b"\x89PNG\r\n\x1a\npayload-alpha";
        let png_b = b"\x89PNG\r\n\x1a\npayload-bravo";
        let png_c = b"\x89PNG\r\n\x1a\npayload-charlie";

        let path_a1 = ImagePasteStaging::stage_png(&dir, png_a)?;
        let path_a2 = ImagePasteStaging::stage_png(&dir, png_a)?;
        assert_eq!(path_a1, path_a2);
        assert_eq!(fs::read(&path_a1)?, png_a);

        let path_b = ImagePasteStaging::stage_png(&dir, png_b)?;
        let path_c = ImagePasteStaging::stage_png(&dir, png_c)?;
        assert_ne!(path_a1, path_b);
        assert_ne!(path_b, path_c);

        // Freshly staged files within `min_age_secs` must never be prematurely deleted even if `max_files = 1`.
        let deleted_protected = ImagePasteStaging::prune_budget(&dir, 1, 1024, 600);
        assert_eq!(deleted_protected, 0);
        assert!(path_a1.is_file() && path_b.is_file() && path_c.is_file());

        // When `min_age_secs = 0`, budget pruning trims surplus files down to `max_files = 2`.
        let deleted_unprotected = ImagePasteStaging::prune_budget(&dir, 2, 1024, 0);
        assert_eq!(deleted_unprotected, 1);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn counterexample_reused_stale_staged_png_refreshes_mtime_and_survives_prune() -> TestResult {
        let dir = std::env::temp_dir().join(format!(
            "cbx_img_staging_stale_reuse_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;

        // 1. Stage a target PNG and backdate its mtime well beyond the 10-minute grace window.
        let target_png = b"\x89PNG\r\n\x1a\nreused-stale-target-image";
        let target_path = ImagePasteStaging::stage_png(&dir, target_png)?;
        let stale_time = SystemTime::now()
            .checked_sub(Duration::from_secs(
                DEFAULT_IMAGE_STAGING_MIN_AGE_SECS + 600,
            ))
            .unwrap_or(UNIX_EPOCH);
        fs::File::options()
            .write(true)
            .open(&target_path)?
            .set_modified(stale_time)?;

        // 2. Populate `DEFAULT_IMAGE_STAGING_MAX_FILES` newer staged files so the directory is
        //    over the file-count budget.
        for idx in 0..DEFAULT_IMAGE_STAGING_MAX_FILES {
            let mut payload = b"\x89PNG\r\n\x1a\n".to_vec();
            payload.extend_from_slice(format!("newer-staged-file-{idx:02}").as_bytes());
            let _ = ImagePasteStaging::stage_png(&dir, &payload)?;
        }

        // 3. Re-stage the identical target PNG (reusing `target_path`) and immediately prune.
        let reused_path = ImagePasteStaging::stage_png(&dir, target_png)?;
        assert_eq!(reused_path, target_path);

        let _ = ImagePasteStaging::prune_budget(
            &dir,
            DEFAULT_IMAGE_STAGING_MAX_FILES,
            DEFAULT_IMAGE_STAGING_MAX_BYTES,
            DEFAULT_IMAGE_STAGING_MIN_AGE_SECS,
        );
        assert!(
            reused_path.is_file(),
            "reused staged PNG must refresh mtime so immediate budget pruning does not delete it"
        );
        assert_eq!(fs::read(&reused_path)?, target_png);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
