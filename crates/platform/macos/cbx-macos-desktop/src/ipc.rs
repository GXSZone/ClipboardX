//! macOS zero-polling single-instance lock (RAII `flock` with explicit `unlock`) and blocking
//! Unix Domain Socket wakeup IPC listener.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use cbx_model::WakeupCommand;

/// Encodes a [`WakeupCommand`] into a single-byte wire frame for the Unix Domain Socket.
pub const fn encode_wakeup_command(command: WakeupCommand) -> u8 {
    match command {
        WakeupCommand::ShowPanel => b'S',
        WakeupCommand::TogglePanel => b'T',
    }
}

/// Decodes a single-byte wire frame into a [`WakeupCommand`].
pub const fn decode_wakeup_command(byte: u8) -> Option<WakeupCommand> {
    match byte {
        b'S' => Some(WakeupCommand::ShowPanel),
        b'T' => Some(WakeupCommand::TogglePanel),
        _ => None,
    }
}

fn sanitize_user_tag(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "user".to_owned()
    } else {
        cleaned
    }
}

/// Computes sanitized per-user `(lock_path, socket_path)` inside `base_dir`.
pub fn instance_paths_for(base_dir: &Path, user_tag: &str) -> (PathBuf, PathBuf) {
    let suffix = sanitize_user_tag(user_tag);
    (
        base_dir.join(format!("clipboardx-instance-{suffix}.lock")),
        base_dir.join(format!("clipboardx-wakeup-{suffix}.sock")),
    )
}

/// Computes the default per-user `(lock_path, socket_path)` in `$TMPDIR` / system temp dir.
pub fn default_instance_paths() -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir();
    let user_tag = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".to_owned());
    instance_paths_for(&base, &user_tag)
}

/// RAII exclusive file lock guard that explicitly calls `File::unlock()` on `Drop` so kernel
/// `flock` ownership releases synchronously even when concurrent threads invoke `posix_spawn`.
#[derive(Debug)]
pub struct ExclusiveFileLock {
    file: Option<File>,
}

impl ExclusiveFileLock {
    pub fn try_acquire_at(path: &Path) -> Option<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)
            .ok()?;
        file.try_lock().ok()?;
        Some(Self { file: Some(file) })
    }

    pub fn release(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
    }
}

impl Drop for ExclusiveFileLock {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::fs;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use cbx_model::{PlatformError, WakeupCommand};
    use cbx_plat_desktop::{SingleInstanceGuard, WakeupCallback};

    use super::{
        ExclusiveFileLock, decode_wakeup_command, default_instance_paths, encode_wakeup_command,
    };

    pub fn acquire_single_instance(
        on_wakeup: WakeupCallback,
    ) -> Result<Option<SingleInstanceGuard>, PlatformError> {
        let (lock_path, sock_path) = default_instance_paths();
        let Some(mut lock_guard) = ExclusiveFileLock::try_acquire_at(&lock_path) else {
            return Ok(None);
        };

        // Remove any stale socket left by an unclean previous crash now that we own the flock.
        let _ = fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).map_err(|err| {
            PlatformError::SingleInstance(format!("bind macOS wakeup socket failed: {err}"))
        })?;
        let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600));

        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let worker_sock = sock_path.clone();

        let join = std::thread::Builder::new()
            .name("cbx-macos-wakeup-ipc".to_owned())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if stop_worker.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = incoming else {
                        continue;
                    };
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut buf = [0u8; 1];
                    if stream.read_exact(&mut buf).is_ok()
                        && let Some(cmd) = decode_wakeup_command(buf[0])
                    {
                        on_wakeup(cmd);
                    }
                }
                let _ = fs::remove_file(&worker_sock);
            })
            .map_err(|err| {
                PlatformError::SingleInstance(format!("spawn wakeup IPC thread failed: {err}"))
            })?;

        Ok(Some(SingleInstanceGuard::new(move || {
            stop.store(true, Ordering::Release);
            // Connect once to unblock `listener.incoming()` cleanly with zero polling.
            let _ = UnixStream::connect(&sock_path);
            let _ = join.join();
            let _ = fs::remove_file(&sock_path);
            lock_guard.release();
        })))
    }

    pub fn notify_primary_instance(command: WakeupCommand) -> Result<(), PlatformError> {
        let (_, sock_path) = default_instance_paths();
        let mut stream = UnixStream::connect(&sock_path).map_err(|err| {
            PlatformError::SingleInstance(format!("connect macOS wakeup socket failed: {err}"))
        })?;
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        stream
            .write_all(&[encode_wakeup_command(command)])
            .map_err(|err| {
                PlatformError::SingleInstance(format!("write macOS wakeup command failed: {err}"))
            })?;
        let _ = stream.flush();
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use cbx_model::{PlatformError, WakeupCommand};
    use cbx_plat_desktop::{SingleInstanceGuard, WakeupCallback};

    pub fn acquire_single_instance(
        _on_wakeup: WakeupCallback,
    ) -> Result<Option<SingleInstanceGuard>, PlatformError> {
        Ok(Some(SingleInstanceGuard::new(|| {})))
    }

    pub fn notify_primary_instance(_command: WakeupCommand) -> Result<(), PlatformError> {
        Ok(())
    }
}

pub(crate) use imp::{acquire_single_instance, notify_primary_instance};

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn encodes_and_decodes_wakeup_commands_and_sanitizes_paths() {
        assert_eq!(
            decode_wakeup_command(encode_wakeup_command(WakeupCommand::ShowPanel)),
            Some(WakeupCommand::ShowPanel)
        );
        assert_eq!(
            decode_wakeup_command(encode_wakeup_command(WakeupCommand::TogglePanel)),
            Some(WakeupCommand::TogglePanel)
        );
        assert_eq!(decode_wakeup_command(b'?'), None);

        let (lock, sock) = instance_paths_for(Path::new("/tmp"), "../alice_01!");
        assert_eq!(
            lock,
            PathBuf::from("/tmp/clipboardx-instance-alice_01.lock")
        );
        assert_eq!(sock, PathBuf::from("/tmp/clipboardx-wakeup-alice_01.sock"));
    }

    #[test]
    fn exclusive_file_lock_blocks_duplicate_and_unlocks_explicitly() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "cbx-macos-desktop-lock-{}-{nanos}.lock",
            std::process::id()
        ));
        let first = ExclusiveFileLock::try_acquire_at(&path);
        assert!(first.is_some());
        assert!(ExclusiveFileLock::try_acquire_at(&path).is_none());
        drop(first);
        let second = ExclusiveFileLock::try_acquire_at(&path);
        assert!(second.is_some());
        drop(second);
        let _ = std::fs::remove_file(&path);
    }
}
