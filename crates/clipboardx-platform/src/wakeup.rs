#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// File name inside the ClipboardX data directory carrying a secondary-instance wakeup signal.
const WAKEUP_SIGNAL_FILE_NAME: &str = "wakeup.signal";

/// Signal sent by a secondary ClipboardX process to wake or toggle the running primary instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleInstanceWakeup {
    Wake,
    Toggle,
}

fn wakeup_signal_path(data_dir: &Path) -> PathBuf {
    data_dir.join(WAKEUP_SIGNAL_FILE_NAME)
}

fn parse_wakeup_payload(raw: &str) -> SingleInstanceWakeup {
    let normalized = raw.trim_start_matches('\u{FEFF}').trim();
    if normalized.eq_ignore_ascii_case("toggle") {
        SingleInstanceWakeup::Toggle
    } else {
        SingleInstanceWakeup::Wake
    }
}

/// Writes `data_dir/wakeup.signal` (`"wake"` or `"toggle"`), creating `data_dir` if needed.
pub fn send_single_instance_wakeup(
    data_dir: &Path,
    signal: SingleInstanceWakeup,
) -> io::Result<()> {
    fs::create_dir_all(data_dir)?;
    let payload = match signal {
        SingleInstanceWakeup::Wake => "wake",
        SingleInstanceWakeup::Toggle => "toggle",
    };
    fs::write(wakeup_signal_path(data_dir), payload)
}

/// Removes any leftover `wakeup.signal` file from a previous or aborted launch.
pub fn clear_stale_single_instance_wakeup(data_dir: &Path) {
    let _ = fs::remove_file(wakeup_signal_path(data_dir));
}

/// Consumes `data_dir/wakeup.signal` if present: reads its payload, deletes the file, and
/// returns `Toggle` for `"toggle"` (case/whitespace tolerant) or `Wake` for all other payloads.
pub fn poll_single_instance_wakeup(data_dir: &Path) -> Option<SingleInstanceWakeup> {
    let path = wakeup_signal_path(data_dir);
    let raw = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
        Err(_) => return None,
    };
    let _ = fs::remove_file(&path);
    let text = String::from_utf8_lossy(&raw);
    Some(parse_wakeup_payload(&text))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "clipboardx-wakeup-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn send_and_poll_round_trip_creates_data_dir_and_consumes_signal_file() -> io::Result<()> {
        let dir = TempDirGuard::new("round-trip");
        let nested_data_dir = dir.path().join("nested").join("data");
        assert!(!nested_data_dir.exists());
        assert_eq!(poll_single_instance_wakeup(&nested_data_dir), None);

        send_single_instance_wakeup(&nested_data_dir, SingleInstanceWakeup::Wake)?;
        let signal_path = nested_data_dir.join("wakeup.signal");
        assert_eq!(fs::read_to_string(&signal_path)?, "wake");
        assert_eq!(
            poll_single_instance_wakeup(&nested_data_dir),
            Some(SingleInstanceWakeup::Wake)
        );
        assert!(!signal_path.exists());
        assert_eq!(poll_single_instance_wakeup(&nested_data_dir), None);

        send_single_instance_wakeup(&nested_data_dir, SingleInstanceWakeup::Toggle)?;
        assert_eq!(fs::read_to_string(&signal_path)?, "toggle");
        assert_eq!(
            poll_single_instance_wakeup(&nested_data_dir),
            Some(SingleInstanceWakeup::Toggle)
        );
        assert!(!signal_path.exists());
        assert_eq!(poll_single_instance_wakeup(&nested_data_dir), None);
        Ok(())
    }

    #[test]
    fn clear_stale_removes_existing_signal_and_ignores_missing_paths() -> io::Result<()> {
        let dir = TempDirGuard::new("clear-stale");
        // Calling clear on a non-existent directory must be a safe no-op.
        clear_stale_single_instance_wakeup(dir.path());

        send_single_instance_wakeup(dir.path(), SingleInstanceWakeup::Toggle)?;
        assert!(dir.path().join("wakeup.signal").is_file());

        clear_stale_single_instance_wakeup(dir.path());
        assert!(!dir.path().join("wakeup.signal").exists());
        assert_eq!(poll_single_instance_wakeup(dir.path()), None);
        Ok(())
    }

    #[test]
    fn poll_tolerates_case_whitespace_bom_and_defaults_other_payloads_to_wake() -> io::Result<()> {
        let dir = TempDirGuard::new("tolerant-parse");
        fs::create_dir_all(dir.path())?;
        let signal_path = dir.path().join("wakeup.signal");

        for raw in ["TOGGLE", "  ToGgLe \r\n", "\u{FEFF}  toggle\t\n"] {
            fs::write(&signal_path, raw)?;
            assert_eq!(
                poll_single_instance_wakeup(dir.path()),
                Some(SingleInstanceWakeup::Toggle),
                "payload {raw:?} should parse as Toggle"
            );
            assert!(!signal_path.exists());
        }

        for raw in ["WAKE", "  wake  ", "", "   \r\n", "unknown-command"] {
            fs::write(&signal_path, raw)?;
            assert_eq!(
                poll_single_instance_wakeup(dir.path()),
                Some(SingleInstanceWakeup::Wake),
                "payload {raw:?} should default to Wake"
            );
            assert!(!signal_path.exists());
        }

        // Invalid UTF-8 bytes still consume the file cleanly and fall back to Wake.
        fs::write(&signal_path, [0xFF, 0xFE, 0x00])?;
        assert_eq!(
            poll_single_instance_wakeup(dir.path()),
            Some(SingleInstanceWakeup::Wake)
        );
        assert!(!signal_path.exists());
        Ok(())
    }
}
