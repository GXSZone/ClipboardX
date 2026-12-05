//! Kernel-locked single-instance guard and zero-polling Unix Domain Socket wakeup IPC.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use cbx_model::{PlatformError, WakeupCommand};
use cbx_plat_desktop::{SingleInstanceGuard, WakeupCallback};

/// Sanitizes a per-user tag for runtime lock and socket filenames.
pub fn sanitize_user_tag(raw: &str) -> String {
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

/// Computes the per-user lock and Unix socket paths inside `base_dir`.
pub fn runtime_ipc_paths_for(base_dir: &Path, user_tag: &str) -> (PathBuf, PathBuf) {
    let suffix = sanitize_user_tag(user_tag);
    (
        base_dir.join(format!("clipboardx-instance-{suffix}.lock")),
        base_dir.join(format!("clipboardx-wakeup-{suffix}.sock")),
    )
}

/// Computes default per-user runtime paths under `$XDG_RUNTIME_DIR` (falling back to temp dir).
pub fn default_runtime_ipc_paths() -> (PathBuf, PathBuf) {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".to_owned());
    runtime_ipc_paths_for(&base, &user)
}

/// Serializes a [`WakeupCommand`] into a compact wire payload for Unix socket transmission.
pub const fn encode_wakeup_command(command: WakeupCommand) -> &'static [u8] {
    match command {
        WakeupCommand::ShowPanel => b"show\n",
        WakeupCommand::TogglePanel => b"toggle\n",
    }
}

/// Decodes a wire wakeup payload received from a secondary instance.
pub fn decode_wakeup_command(raw: &[u8]) -> WakeupCommand {
    let text = String::from_utf8_lossy(raw);
    let normalized = text.trim_start_matches('\u{FEFF}').trim();
    if normalized.eq_ignore_ascii_case("toggle") {
        WakeupCommand::TogglePanel
    } else {
        WakeupCommand::ShowPanel
    }
}

/// Kernel-enforced exclusive file lock that explicitly calls `File::unlock()` on drop so
/// concurrent `posix_spawn` descriptors never delay lock release.
pub struct ExplicitUnlockFileGuard {
    file: Option<File>,
}

impl ExplicitUnlockFileGuard {
    pub fn try_acquire(path: &Path) -> Result<Option<Self>, PlatformError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(|err| {
                PlatformError::SingleInstance(format!("open instance lock file failed: {err}"))
            })?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { file: Some(file) })),
            Err(_) => Ok(None),
        }
    }

    pub fn release(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
    }
}

impl Drop for ExplicitUnlockFileGuard {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(target_os = "linux")]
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
        ExplicitUnlockFileGuard, decode_wakeup_command, default_runtime_ipc_paths,
        encode_wakeup_command,
    };

    pub fn acquire_single_instance(
        on_wakeup: WakeupCallback,
    ) -> Result<Option<SingleInstanceGuard>, PlatformError> {
        let (lock_path, sock_path) = default_runtime_ipc_paths();
        let Some(mut lock_guard) = ExplicitUnlockFileGuard::try_acquire(&lock_path)? else {
            return Ok(None);
        };

        if let Some(parent) = sock_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::remove_file(&sock_path);

        let listener = UnixListener::bind(&sock_path).map_err(|err| {
            lock_guard.release();
            PlatformError::SingleInstance(format!("bind wakeup unix socket failed: {err}"))
        })?;
        let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600));

        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let worker_sock_path = sock_path.clone();

        let join_handle = std::thread::Builder::new()
            .name("cbx-linux-wakeup-ipc".to_owned())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if stop_worker.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = incoming else {
                        continue;
                    };
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut buf = [0u8; 64];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if stop_worker.load(Ordering::Acquire) {
                        break;
                    }
                    if n > 0 {
                        let cmd = decode_wakeup_command(&buf[..n]);
                        on_wakeup(cmd);
                    }
                }
                let _ = fs::remove_file(&worker_sock_path);
            })
            .map_err(|err| {
                let _ = fs::remove_file(&sock_path);
                lock_guard.release();
                PlatformError::SingleInstance(format!("spawn wakeup IPC thread failed: {err}"))
            })?;

        Ok(Some(SingleInstanceGuard::new(move || {
            stop.store(true, Ordering::Release);
            // Unblock `listener.incoming()` cleanly by opening a dummy connection.
            let _ = UnixStream::connect(&sock_path);
            let _ = join_handle.join();
            let _ = fs::remove_file(&sock_path);
            lock_guard.release();
        })))
    }

    pub fn notify_primary_instance(command: WakeupCommand) -> Result<(), PlatformError> {
        let (_, sock_path) = default_runtime_ipc_paths();
        let mut stream = UnixStream::connect(&sock_path).map_err(|err| {
            PlatformError::SingleInstance(format!("connect wakeup unix socket failed: {err}"))
        })?;
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        stream
            .write_all(encode_wakeup_command(command))
            .and_then(|()| stream.flush())
            .map_err(|err| {
                PlatformError::SingleInstance(format!("send wakeup command failed: {err}"))
            })
    }
}

#[cfg(not(target_os = "linux"))]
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

pub fn acquire_single_instance(
    on_wakeup: WakeupCallback,
) -> Result<Option<SingleInstanceGuard>, PlatformError> {
    imp::acquire_single_instance(on_wakeup)
}

pub fn notify_primary_instance(command: WakeupCommand) -> Result<(), PlatformError> {
    imp::notify_primary_instance(command)
}
