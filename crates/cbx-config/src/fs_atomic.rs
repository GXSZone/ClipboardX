//! Unified crash-safe atomic file persistence helpers with fsync durability,
//! transient permission-conflict retries, and optional owner-only file permissions.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static ATOMIC_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

const RENAME_RETRY_DELAYS_MS: &[u64] = &[5, 15, 30, 50];

/// Generates a unique same-directory temporary file path prefixed with `.{base}.{pid}.{seq}.tmp`.
pub fn unique_temp_path(target: &Path, fallback_name: &str) -> PathBuf {
    let seq = ATOMIC_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = target
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback_name);
    target.with_file_name(format!(".{base}.{}.{seq}.tmp", std::process::id()))
}

/// Renames `src` over `dst`, retrying transient `PermissionDenied` sharing conflicts
/// (for example antivirus scanners or concurrent readers on Windows) with bounded backoff.
pub fn rename_replacing_with_retry(src: &Path, dst: &Path) -> std::io::Result<()> {
    retry_rename_with_op(
        RENAME_RETRY_DELAYS_MS,
        || fs::rename(src, dst),
        |delay_ms| std::thread::sleep(Duration::from_millis(delay_ms)),
    )
}

fn retry_rename_with_op(
    retry_delays_ms: &[u64],
    mut op: impl FnMut() -> std::io::Result<()>,
    mut on_sleep: impl FnMut(u64),
) -> std::io::Result<()> {
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(()) => return Ok(()),
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && attempt < retry_delays_ms.len() =>
            {
                on_sleep(retry_delays_ms[attempt]);
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Atomically writes `bytes` to `target` via same-directory temp file, `sync_all`,
/// and bounded permission-conflict rename retries.
pub fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_bytes_atomic_impl(target, bytes, false, false)
}

/// Atomically writes `bytes` to `target` with owner-only (`0o600` on Unix) permissions.
pub fn write_bytes_atomic_owner_only(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_bytes_atomic_impl(target, bytes, true, false)
}

/// Atomically writes `bytes` to `target` only when `target` does not already exist,
/// treating concurrent creation of the same content-addressed file as success.
pub fn write_bytes_atomic_if_absent(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if target.exists() {
        return Ok(());
    }
    write_bytes_atomic_impl(target, bytes, false, true)
}

fn write_bytes_atomic_impl(
    target: &Path,
    bytes: &[u8],
    owner_only: bool,
    if_absent: bool,
) -> std::io::Result<()> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let tmp_path = unique_temp_path(target, "payload");
    let write_res = (|| -> std::io::Result<()> {
        let mut file = if owner_only {
            open_owner_only_temp_file(&tmp_path)?
        } else {
            File::create(&tmp_path)?
        };
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if owner_only {
            enforce_owner_only_permissions(&tmp_path)?;
        }
        Ok(())
    })();
    if let Err(err) = write_res {
        remove_temp_file(&tmp_path);
        return Err(err);
    }

    if if_absent && target.exists() {
        remove_temp_file(&tmp_path);
        return Ok(());
    }

    if let Err(err) = rename_replacing_with_retry(&tmp_path, target) {
        remove_temp_file(&tmp_path);
        if if_absent && target.exists() {
            return Ok(());
        }
        return Err(err);
    }

    if owner_only {
        enforce_owner_only_permissions(target)?;
    }
    Ok(())
}

fn open_owner_only_temp_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(unix)]
fn enforce_owner_only_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = fs::metadata(path)?;
    let mode = metadata.permissions().mode() & 0o777;
    if mode != 0o600 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(windows)]
fn enforce_owner_only_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let username = std::env::var("USERNAME")
        .map_err(|_| std::io::Error::other("USERNAME is unavailable for ACL enforcement"))?;
    let principal = match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() && !username.contains('\\') => {
            format!("{domain}\\{username}")
        }
        _ => username,
    };
    let status = Command::new("icacls")
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("{principal}:F"))
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "icacls failed to restrict owner-only ACL for {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn enforce_owner_only_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Removes a leftover temp file after a failed or redundant write, logging failures other
/// than an already-absent path instead of discarding them.
fn remove_temp_file(path: &Path) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(error = %err, path = %path.display(), "atomic write cleanup failed");
    }
}

/// Removes stale crash-orphaned atomic temporary files (`.{base}.{pid}.{seq}.tmp`) directly
/// inside `dir` whose modification age is at least `min_age`, without touching live target files.
pub fn sweep_stale_temp_files(dir: &Path, min_age: Duration) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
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
#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "cbx_fs_atomic_{tag}_{}_{}",
            std::process::id(),
            ATOMIC_TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn counterexample_rename_retry_recovers_from_transient_permission_denied() {
        let mut calls = 0usize;
        let mut slept = Vec::new();
        let res = retry_rename_with_op(
            &[5, 15, 30, 50],
            || {
                calls += 1;
                if calls <= 3 {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "transient antivirus lock",
                    ))
                } else {
                    Ok(())
                }
            },
            |ms| slept.push(ms),
        );
        assert!(res.is_ok());
        assert_eq!(calls, 4);
        assert_eq!(slept, vec![5, 15, 30]);
    }

    #[test]
    fn property_retry_policy_respects_error_kind_and_attempt_bound() {
        for fail_count in 0..=8usize {
            let mut calls = 0usize;
            let mut sleeps = 0usize;
            let res = retry_rename_with_op(
                RENAME_RETRY_DELAYS_MS,
                || {
                    calls += 1;
                    if calls <= fail_count {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "locked",
                        ))
                    } else {
                        Ok(())
                    }
                },
                |_| sleeps += 1,
            );
            if fail_count <= RENAME_RETRY_DELAYS_MS.len() {
                assert!(res.is_ok());
                assert_eq!(calls, fail_count + 1);
                assert_eq!(sleeps, fail_count);
            } else {
                assert_eq!(
                    res.err().map(|e| e.kind()),
                    Some(std::io::ErrorKind::PermissionDenied)
                );
                assert_eq!(calls, RENAME_RETRY_DELAYS_MS.len() + 1);
                assert_eq!(sleeps, RENAME_RETRY_DELAYS_MS.len());
            }
        }

        // Non-PermissionDenied errors fail immediately without sleeping.
        for kind in [
            std::io::ErrorKind::NotFound,
            std::io::ErrorKind::InvalidInput,
            std::io::ErrorKind::AlreadyExists,
        ] {
            let mut calls = 0usize;
            let mut sleeps = 0usize;
            let res = retry_rename_with_op(
                RENAME_RETRY_DELAYS_MS,
                || {
                    calls += 1;
                    Err(std::io::Error::new(kind, "non-retryable"))
                },
                |_| sleeps += 1,
            );
            assert_eq!(res.err().map(|e| e.kind()), Some(kind));
            assert_eq!(calls, 1);
            assert_eq!(sleeps, 0);
        }
    }

    #[test]
    fn property_atomic_write_variants_leave_zero_temp_files_and_preserve_bytes() {
        let dir = temp_test_dir("variants");
        let target = dir.join("nested").join("state.bin");

        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for round in 0..16usize {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let len = (seed as usize) % 512;
            let payload: Vec<u8> = (0..len)
                .map(|idx| ((seed >> ((idx % 8) * 8)) ^ (idx as u64)) as u8)
                .collect();

            if round % 2 == 0 {
                assert!(write_bytes_atomic(&target, &payload).is_ok());
            } else {
                assert!(write_bytes_atomic_owner_only(&target, &payload).is_ok());
            }
            assert_eq!(fs::read(&target).ok().as_deref(), Some(payload.as_slice()));
        }

        let absent_target = dir.join("cas.blob");
        assert!(write_bytes_atomic_if_absent(&absent_target, b"first-version").is_ok());
        assert!(write_bytes_atomic_if_absent(&absent_target, b"second-version").is_ok());
        assert_eq!(
            fs::read(&absent_target).ok().as_deref(),
            Some(&b"first-version"[..])
        );

        let leftover_temps = fs::read_dir(dir.join("nested"))
            .ok()
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.file_name().to_str().is_some_and(|n| n.ends_with(".tmp")))
                    .count()
            })
            .unwrap_or(99);
        assert_eq!(leftover_temps, 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
