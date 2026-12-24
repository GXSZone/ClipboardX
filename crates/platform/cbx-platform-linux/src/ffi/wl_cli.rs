//! Bounded timeout-guarded `wl-paste` / `wl-copy` CLI fallback helpers for Linux Wayland.
//!
//! Used strictly as a last-resort fallback when neither the pure-Rust native Wayland data-control
//! socket client nor the GNOME Shell / XDG Portal clipboard bridges can serve the session.

#[cfg(target_os = "linux")]
pub(crate) use linux_imp::{
    run_wl_copy_input, run_wl_paste_bounded, try_spawn_wl_paste_watch_child,
    wl_copy_supports_sensitive_flag, wl_paste_supports_watch_flag,
};

/// Returns `true` when `wl-copy --help` advertises `--sensitive` (`wl-clipboard` 2.3.0+).
pub fn wl_copy_help_supports_sensitive(help_text: &str) -> bool {
    help_text
        .split_ascii_whitespace()
        .any(|tok| tok.trim_end_matches([',', ':']) == "--sensitive")
}

/// Builds the `wl-copy` argument list for `mime`, prepending `--sensitive` when writing
/// confidential payloads on `wl-clipboard` 2.3.0+ (emitting `x-kde-passwordManagerHint`).
pub fn build_wl_copy_args(
    mime: &'static str,
    confidential: bool,
    supports_sensitive: bool,
) -> Vec<&'static str> {
    if confidential && supports_sensitive {
        vec!["--sensitive", "--type", mime]
    } else {
        vec!["--type", mime]
    }
}

#[cfg(target_os = "linux")]
mod linux_imp {
    use std::io::{self, Read, Write};
    use std::process::{Child, Command, Stdio};
    use std::sync::OnceLock;
    use std::thread;
    use std::time::{Duration, Instant};

    use cbx_domain::PlatformError;

    use super::wl_copy_help_supports_sensitive;
    use crate::ffi::child_reaper::{DetachedChildReaper, kill_and_reap_child_now};

    const WL_CMD_TIMEOUT: Duration = Duration::from_millis(650);
    const MAX_DETACHED_WL_COPY_CHILDREN: usize = 16;
    const WL_COPY_REAPER_POLL_INTERVAL: Duration = Duration::from_millis(200);

    pub(crate) struct BoundedOutput {
        pub(crate) success: bool,
        pub(crate) stdout: Vec<u8>,
        pub(crate) stderr: String,
    }

    fn run_wl_cmd_bounded(bin: &str, args: &[&str], max_bytes: usize) -> Option<BoundedOutput> {
        let mut cmd = Command::new(bin);
        cbx_platform_shared::apply_clean_room_external_child_env(&mut cmd);
        let mut child = cmd
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;

        let stdout_pipe = child.stdout.take()?;
        let stderr_pipe = child.stderr.take()?;

        let out_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout_pipe
                .take((max_bytes as u64).saturating_add(1))
                .read_to_end(&mut buf);
            buf
        });
        let err_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr_pipe.take(4096).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        });

        let deadline = Instant::now() + WL_CMD_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    thread::sleep(Duration::from_millis(12));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        }?;

        let mut stdout = out_handle.join().ok()?;
        let stderr = err_handle.join().unwrap_or_default();
        if stdout.len() > max_bytes {
            stdout.truncate(max_bytes);
            if args
                .iter()
                .any(|arg| arg.starts_with("text/") || *arg == "UTF8_STRING")
            {
                cbx_platform_shared::trim_utf8_bytes_to_char_boundary(&mut stdout);
            }
        }
        Some(BoundedOutput {
            success: status.success(),
            stdout,
            stderr,
        })
    }

    pub(crate) fn run_wl_paste_bounded(args: &[&str], max_bytes: usize) -> Option<BoundedOutput> {
        run_wl_cmd_bounded("wl-paste", args, max_bytes)
    }

    pub(crate) fn wl_copy_supports_sensitive_flag() -> bool {
        static SUPPORTS_SENSITIVE: OnceLock<bool> = OnceLock::new();
        *SUPPORTS_SENSITIVE.get_or_init(|| {
            run_wl_cmd_bounded("wl-copy", &["--help"], 16 * 1024).is_some_and(|out| {
                let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), out.stderr);
                wl_copy_help_supports_sensitive(&combined)
            })
        })
    }

    fn reap_detached_wl_copy(child: Child) {
        static REAPER: OnceLock<DetachedChildReaper<Child>> = OnceLock::new();
        REAPER
            .get_or_init(|| {
                DetachedChildReaper::new(
                    MAX_DETACHED_WL_COPY_CHILDREN,
                    WL_COPY_REAPER_POLL_INTERVAL,
                )
            })
            .enqueue(child);
    }

    pub(crate) fn run_wl_copy_input(
        args: &[&str],
        payload_bytes: &[u8],
    ) -> Result<(), PlatformError> {
        let mut cmd = Command::new("wl-copy");
        cbx_platform_shared::apply_clean_room_external_child_env(&mut cmd);
        let mut child = cmd
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| PlatformError::clipboard(format!("spawn wl-copy failed: {err}")))?;

        if let Some(mut stdin) = child.stdin.take()
            && let Err(err) = stdin.write_all(payload_bytes)
        {
            drop(stdin);
            // Reap the killed failed child inline rather than consuming a slot in the detached live
            // selection reaper (which would risk evicting an active `wl-copy` serving clipboard data).
            kill_and_reap_child_now(&mut child);
            return Err(PlatformError::clipboard(format!(
                "write to wl-copy stdin failed: {err}"
            )));
        }

        let deadline = Instant::now() + WL_CMD_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if status.success() {
                        return Ok(());
                    }
                    return Err(PlatformError::clipboard(format!(
                        "wl-copy exited with status {status}"
                    )));
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        // Do not kill `wl-copy` because compositors without daemon fork keep the
                        // child alive to serve the active Wayland selection; hand off for async reap.
                        reap_detached_wl_copy(child);
                        return Ok(());
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                    if Instant::now() >= deadline {
                        reap_detached_wl_copy(child);
                        return Ok(());
                    }
                }
                Err(err) => {
                    kill_and_reap_child_now(&mut child);
                    return Err(PlatformError::clipboard(format!(
                        "wait wl-copy failed: {err}"
                    )));
                }
            }
        }
    }

    pub(crate) fn wl_paste_supports_watch_flag() -> bool {
        static SUPPORTS_WATCH: OnceLock<bool> = OnceLock::new();
        *SUPPORTS_WATCH.get_or_init(|| {
            run_wl_paste_bounded(&["--help"], 16 * 1024).is_some_and(|out| {
                let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), out.stderr);
                combined.contains("--watch")
            })
        })
    }

    pub(crate) fn try_spawn_wl_paste_watch_child() -> Option<(Child, std::process::ChildStdout)> {
        if !wl_paste_supports_watch_flag() {
            return None;
        }
        let mut cmd = Command::new("wl-paste");
        cbx_platform_shared::apply_clean_room_external_child_env(&mut cmd);
        let mut child = cmd
            .args([
                "--watch",
                "sh",
                "-c",
                "printf '%s\\n' \"${CLIPBOARD_STATE:-data}\"",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        // Verify the child did not immediately fail (e.g. unsupported flag or compositor rejection).
        thread::sleep(Duration::from_millis(35));
        match child.try_wait() {
            Ok(None) => {
                let stdout = child.stdout.take()?;
                Some((child, stdout))
            }
            Ok(Some(_)) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                None
            }
        }
    }
}
