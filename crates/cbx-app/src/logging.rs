//! Zero-dependency daily-rotating, duplicate-coalescing, session-bounded file logger
//! and privacy-sanitized crash panic hook.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_engine::AppPaths;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::prelude::*;

pub const MAX_LOG_BYTES_PER_SESSION: usize = 16 * 1024 * 1024;
const MAX_CRASH_LOG_BYTES: u64 = 1024 * 1024;
const MAX_RETAINED_DAILY_LOGS: usize = 7;
const LOG_FILENAME_PREFIX: &str = "clipboardx.log";
const LOG_TRUNCATED_NOTICE: &[u8] =
    b"\n[ClipboardX] log size limit reached for this session; further log entries suppressed\n";

/// Session-bounded `Write` wrapper that stops emitting after `max_bytes` and writes a single
/// truncation notice so runaway loops never exhaust user disk space.
pub struct BoundedLogWriter<W: Write> {
    pub(crate) inner: W,
    written_bytes: usize,
    max_bytes: usize,
    truncated: bool,
}

impl<W: Write> BoundedLogWriter<W> {
    pub fn new(inner: W, max_bytes: usize) -> Self {
        Self {
            inner,
            written_bytes: 0,
            max_bytes,
            truncated: false,
        }
    }
}

impl<W: Write> Write for BoundedLogWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.truncated {
            return Ok(buf.len());
        }
        if self.written_bytes.saturating_add(buf.len()) > self.max_bytes {
            self.truncated = true;
            let _ = self.inner.write_all(LOG_TRUNCATED_NOTICE);
            let _ = self.inner.flush();
            return Ok(buf.len());
        }
        let n = self.inner.write(buf)?;
        self.written_bytes = self.written_bytes.saturating_add(n);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Deduplicating rate-limited writer that folds consecutive identical log lines
/// (normalized past the leading RFC3339 timestamp token) into a single summary count.
pub struct DeduplicatingLogWriter<W: Write> {
    pub(crate) inner: W,
    last_signature: Vec<u8>,
    suppressed_repeats: u64,
}

impl<W: Write> DeduplicatingLogWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            last_signature: Vec::new(),
            suppressed_repeats: 0,
        }
    }

    fn flush_repeat_notice(&mut self) -> std::io::Result<()> {
        if self.suppressed_repeats > 0 {
            let count = self.suppressed_repeats;
            self.suppressed_repeats = 0;
            let notice = format!("[ClipboardX] previous log entry repeated {count} more time(s)\n");
            self.inner.write_all(notice.as_bytes())?;
        }
        Ok(())
    }
}

impl<W: Write> Write for DeduplicatingLogWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let sig = strip_leading_timestamp(buf);
        if !sig.is_empty() && sig == self.last_signature.as_slice() {
            self.suppressed_repeats = self.suppressed_repeats.saturating_add(1);
            return Ok(buf.len());
        }
        self.flush_repeat_notice()?;
        self.last_signature.clear();
        self.last_signature.extend_from_slice(sig);
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flush_repeat_notice()?;
        self.inner.flush()
    }
}

fn strip_leading_timestamp(line: &[u8]) -> &[u8] {
    // Skip leading ISO timestamp token (`2026-12-08T...Z `) when comparing consecutive events.
    let trimmed = line.trim_ascii_start();
    if trimmed.len() > 20
        && trimmed[4] == b'-'
        && trimmed[7] == b'-'
        && (trimmed[10] == b'T' || trimmed[10] == b' ')
        && let Some(space_idx) = trimmed.iter().position(|&b| b == b' ')
    {
        return trimmed[space_idx + 1..].trim_ascii();
    }
    trimmed.trim_ascii()
}

struct DailyRollingFile {
    logs_dir: PathBuf,
    current_day: i64,
    file: File,
}

impl DailyRollingFile {
    fn open(logs_dir: &Path) -> Option<Self> {
        fs::create_dir_all(logs_dir).ok()?;
        let (day, date_tag) = current_utc_day_and_tag();
        prune_old_daily_logs(logs_dir, MAX_RETAINED_DAILY_LOGS.saturating_sub(1));
        let path = logs_dir.join(format!("{LOG_FILENAME_PREFIX}.{date_tag}"));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()?;
        Some(Self {
            logs_dir: logs_dir.to_path_buf(),
            current_day: day,
            file,
        })
    }

    fn rotate_if_needed(&mut self) {
        let (day, date_tag) = current_utc_day_and_tag();
        if day == self.current_day {
            return;
        }
        let next_path = self
            .logs_dir
            .join(format!("{LOG_FILENAME_PREFIX}.{date_tag}"));
        if let Ok(next_file) = OpenOptions::new().create(true).append(true).open(next_path) {
            let _ = self.file.flush();
            self.file = next_file;
            self.current_day = day;
            prune_old_daily_logs(&self.logs_dir, MAX_RETAINED_DAILY_LOGS);
        }
    }
}

impl Write for DailyRollingFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.rotate_if_needed();
        self.file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn current_utc_day_and_tag() -> (i64, String) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let (y, m, d) = civil_date_from_days(days);
    (days, format!("{y:04}-{m:02}-{d:02}"))
}

fn civil_date_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn prune_old_daily_logs(logs_dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return;
    };
    let mut matching: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let s = name.to_str()?;
            s.starts_with("clipboardx.log.").then(|| e.path())
        })
        .collect();
    if matching.len() <= keep {
        return;
    }
    matching.sort();
    let remove_count = matching.len().saturating_sub(keep);
    for stale in matching.into_iter().take(remove_count) {
        let _ = fs::remove_file(stale);
    }
}

type SharedSink = Arc<Mutex<DeduplicatingLogWriter<BoundedLogWriter<DailyRollingFile>>>>;

#[derive(Clone)]
struct SharedMakeWriter(SharedSink);

struct LockedSinkGuard(SharedSink);

impl Write for LockedSinkGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.0.lock() {
            Ok(mut guard) => guard.write(buf),
            Err(_) => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.0.lock() {
            Ok(mut guard) => guard.flush(),
            Err(_) => Ok(()),
        }
    }
}

impl<'a> MakeWriter<'a> for SharedMakeWriter {
    type Writer = LockedSinkGuard;

    fn make_writer(&'a self) -> Self::Writer {
        LockedSinkGuard(Arc::clone(&self.0))
    }
}

/// RAII flush guard flushing buffered repeat counts when `main` exits.
pub struct LogFlushGuard(SharedSink);

impl Drop for LogFlushGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.lock() {
            let _ = guard.flush();
        }
    }
}

/// Builds a daily rolling, rate-limited, 16MiB-bounded log sink under `logs_dir`.
pub fn build_rolling_log_sink(logs_dir: &Path) -> Option<LogFlushGuard> {
    let daily = DailyRollingFile::open(logs_dir)?;
    let bounded = BoundedLogWriter::new(daily, MAX_LOG_BYTES_PER_SESSION);
    let dedup = DeduplicatingLogWriter::new(bounded);
    Some(LogFlushGuard(Arc::new(Mutex::new(dedup))))
}

/// Initializes process-wide `tracing` file logging and installs the privacy-sanitized panic hook.
pub fn init_logging() -> Option<LogFlushGuard> {
    let paths = AppPaths::resolve_default().ok()?;
    let guard = build_rolling_log_sink(&paths.logs_dir)?;
    let writer = SharedMakeWriter(Arc::clone(&guard.0));
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(writer),
        )
        .try_init();

    install_sanitized_panic_hook(paths.logs_dir);
    Some(guard)
}

/// Formats a crash record keeping only static string literals and redacting dynamic heap strings
/// so clipboard text, vault titles, or window titles never leak into crash logs.
pub fn format_sanitized_panic_record(
    epoch_secs: u64,
    thread_name: &str,
    location: Option<(&str, u32, u32)>,
    static_payload: Option<&'static str>,
    is_dynamic_string: bool,
) -> String {
    let loc = match location {
        Some((file, line, col)) => format!("{file}:{line}:{col}"),
        None => "unknown:0:0".to_owned(),
    };
    let summary = if let Some(msg) = static_payload {
        msg.chars()
            .take(160)
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .collect()
    } else if is_dynamic_string {
        "<redacted dynamic panic payload>".to_owned()
    } else {
        "<non-string panic payload>".to_owned()
    };
    format!("ts={epoch_secs} thread={thread_name} location={loc} reason={summary}\n")
}

/// Installs a panic hook appending sanitized crash records to `logs/clipboardx-crash.log`.
pub fn install_sanitized_panic_hook(logs_dir: PathBuf) {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let epoch_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info.location().map(|l| (l.file(), l.line(), l.column()));
        let static_payload = info.payload().downcast_ref::<&'static str>().copied();
        let is_dynamic_string = info.payload().downcast_ref::<String>().is_some();
        let record = format_sanitized_panic_record(
            epoch_secs,
            thread_name,
            location,
            static_payload,
            is_dynamic_string,
        );

        tracing::error!(
            thread = thread_name,
            location = location
                .map(|(f, l, c)| format!("{f}:{l}:{c}"))
                .as_deref()
                .unwrap_or("unknown:0:0"),
            "ClipboardX encountered an unrecoverable panic"
        );

        let crash_path = logs_dir.join("clipboardx-crash.log");
        let _ = fs::create_dir_all(&logs_dir);
        let reset_file = fs::metadata(&crash_path)
            .map(|m| m.len() >= MAX_CRASH_LOG_BYTES)
            .unwrap_or(false);
        let open_res = OpenOptions::new()
            .create(true)
            .write(true)
            .append(!reset_file)
            .truncate(reset_file)
            .open(&crash_path);
        if let Ok(mut file) = open_res {
            let _ = file.write_all(record.as_bytes());
            let _ = file.flush();
        }
        prev_hook(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_log_writer_caps_session_output_and_emits_notice_once() {
        let mut writer = BoundedLogWriter::new(Vec::<u8>::new(), 16);
        assert_eq!(writer.write(b"12345678").ok(), Some(8));
        assert_eq!(writer.write(b"abcdefgh").ok(), Some(8));
        assert_eq!(writer.write(b"overflow").ok(), Some(8));
        assert_eq!(writer.write(b"more-flood").ok(), Some(10));
        assert!(writer.flush().is_ok());

        let out = String::from_utf8_lossy(&writer.inner);
        assert!(out.starts_with("12345678abcdefgh"));
        assert!(!out.contains("overflow"));
        assert!(!out.contains("more-flood"));
        assert_eq!(
            out.matches("log size limit reached for this session")
                .count(),
            1
        );
    }

    #[test]
    fn deduplicating_log_writer_folds_consecutive_identical_events() {
        let mut writer = DeduplicatingLogWriter::new(Vec::<u8>::new());
        assert!(
            writer
                .write_all(b"2026-12-08T01:00:00Z WARN poll failed\n")
                .is_ok()
        );
        assert!(
            writer
                .write_all(b"2026-12-08T01:00:01Z WARN poll failed\n")
                .is_ok()
        );
        assert!(
            writer
                .write_all(b"2026-12-08T01:00:02Z WARN poll failed\n")
                .is_ok()
        );
        assert!(
            writer
                .write_all(b"2026-12-08T01:00:03Z INFO recovered\n")
                .is_ok()
        );
        assert!(writer.flush().is_ok());

        let out = String::from_utf8_lossy(&writer.inner);
        assert_eq!(out.matches("WARN poll failed").count(), 1);
        assert!(out.contains("repeated 2 more time(s)"));
        assert!(out.contains("INFO recovered"));
    }

    #[test]
    fn sanitized_panic_record_preserves_static_literals_and_redacts_dynamic_strings() {
        let static_rec = format_sanitized_panic_record(
            1_700_000_000,
            "main",
            Some(("crates/cbx-app/src/main.rs", 42, 9)),
            Some("already borrowed: BorrowMutError"),
            false,
        );
        assert!(static_rec.contains("thread=main"));
        assert!(static_rec.contains("location=crates/cbx-app/src/main.rs:42:9"));
        assert!(static_rec.contains("already borrowed: BorrowMutError"));

        let dynamic_rec = format_sanitized_panic_record(1_700_000_001, "worker", None, None, true);
        assert!(dynamic_rec.contains("location=unknown:0:0"));
        assert!(dynamic_rec.contains("<redacted dynamic panic payload>"));
    }

    #[test]
    fn rolling_log_sink_creates_daily_log_file() {
        let dir = std::env::temp_dir().join(format!(
            "cbx_log_sink_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let sink = build_rolling_log_sink(&dir);
        assert!(sink.is_some());
        drop(sink);
        let _ = fs::remove_dir_all(&dir);
    }
}
