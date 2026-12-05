//! Windows `.exe/.old` atomic binary replacement and directory swap helpers.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{SelfUpdateStrategy, UpdateApplyResult, UpdaterError};

pub fn detect_strategy(current_exe: &Path) -> SelfUpdateStrategy {
    if can_write_dir(current_exe.parent()) {
        SelfUpdateStrategy::AtomicBinarySwap
    } else {
        SelfUpdateStrategy::ExternalManual
    }
}

fn can_write_dir(dir: Option<&Path>) -> bool {
    let Some(dir) = dir else {
        return false;
    };
    let probe = dir.join(format!(".cbx-write-probe-{}", std::process::id()));
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    if created {
        let _ = fs::remove_file(&probe);
    }
    created
}

pub fn apply_swap(
    staged_artifact: &Path,
    current_exe: &Path,
    release_url: &str,
) -> Result<UpdateApplyResult, UpdaterError> {
    if detect_strategy(current_exe) == SelfUpdateStrategy::ExternalManual {
        return Ok(UpdateApplyResult::ManualOpenRequired {
            release_url: release_url.to_owned(),
        });
    }
    let backup = current_exe.with_extension("exe.old");
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
    fs::rename(current_exe, &backup)
        .map_err(|e| UpdaterError::Install(format!("move current exe to .old failed: {e}")))?;
    if let Err(rename_err) = fs::rename(staged_artifact, current_exe) {
        // Cross-volume fallback (e.g. staging on C:\ while portable exe lives on D:\):
        // copy into a sibling temporary file on the destination volume, then atomically rename.
        let same_vol_tmp = current_exe.with_extension("exe.new");
        let fallback_ok = fs::copy(staged_artifact, &same_vol_tmp)
            .and_then(|_| fs::rename(&same_vol_tmp, current_exe));
        if let Err(copy_err) = fallback_ok {
            let _ = fs::remove_file(&same_vol_tmp);
            let _ = fs::rename(&backup, current_exe);
            return Err(UpdaterError::Install(format!(
                "promote staged exe failed (rolled back): rename={rename_err}; copy={copy_err}"
            )));
        }
        let _ = fs::remove_file(staged_artifact);
    }
    Ok(UpdateApplyResult::RestartRequired {
        strategy: SelfUpdateStrategy::AtomicBinarySwap,
    })
}

pub fn atomic_swap_directories(a: &Path, b: &Path) -> io::Result<()> {
    if a == b {
        return Ok(());
    }
    if !a.is_dir() || !b.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "both directories must exist before swap",
        ));
    }
    let backup = unique_backup_path(a)?;
    fs::rename(a, &backup)?;
    if let Err(err) = fs::rename(b, a) {
        let _ = fs::rename(&backup, a);
        return Err(err);
    }
    if let Err(err) = fs::rename(&backup, b) {
        let _ = fs::rename(a, b);
        let _ = fs::rename(&backup, a);
        return Err(err);
    }
    Ok(())
}

fn unique_backup_path(anchor: &Path) -> io::Result<PathBuf> {
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = anchor.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "anchor has no parent directory",
        )
    })?;
    let stem = anchor.file_name().and_then(|s| s.to_str()).unwrap_or("dir");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for _ in 0..16 {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
        let cand = parent.join(format!(".{stem}.swap-{}-{nanos}-{seq}", std::process::id()));
        if !cand.exists() {
            return Ok(cand);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate temporary swap path",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_binary_swap_promotes_staged_and_preserves_old_backup() {
        let root = std::env::temp_dir().join(format!("cbx-win-swap-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        assert!(fs::create_dir_all(&root).is_ok());
        let cur = root.join("clipboardx.exe");
        let staged = root.join("staged.exe");
        assert!(fs::write(&cur, b"old-binary").is_ok());
        assert!(fs::write(&staged, b"new-binary").is_ok());

        let res = apply_swap(&staged, &cur, "https://example.com");
        assert_eq!(
            res.ok(),
            Some(UpdateApplyResult::RestartRequired {
                strategy: SelfUpdateStrategy::AtomicBinarySwap
            })
        );
        assert_eq!(fs::read(&cur).ok(), Some(b"new-binary".to_vec()));
        assert_eq!(
            fs::read(cur.with_extension("exe.old")).ok(),
            Some(b"old-binary".to_vec())
        );
        let _ = fs::remove_dir_all(&root);
    }
}
