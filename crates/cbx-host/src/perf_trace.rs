//! Opt-in summon/hide stage timestamps for latency measurement.
//!
//! When `CLIPBOARDX_PERF_TRACE=<file>` is set, [`mark`] appends `<unix_micros>\t<stage>` lines to
//! that file. Only static stage names are written, never clipboard content, window titles, or
//! paths. Unix-epoch microseconds let external probes (hotkey injectors, pixel watchers) align
//! their own wall-clock timestamps with in-app stages. Without the variable, [`mark`] is a single
//! cached branch.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Environment variable selecting the trace output file.
pub const PERF_TRACE_ENV_VAR: &str = "CLIPBOARDX_PERF_TRACE";

fn sink() -> Option<&'static Mutex<File>> {
    static SINK: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    SINK.get_or_init(|| {
        let path = std::env::var_os(PERF_TRACE_ENV_VAR).filter(|p| !p.is_empty())?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
            .map(Mutex::new)
    })
    .as_ref()
}

/// Formats one trace line.
fn format_line(unix_micros: u128, stage: &str) -> String {
    format!("{unix_micros}\t{stage}\n")
}

/// Records that `stage` was reached, when tracing is enabled.
pub fn mark(stage: &'static str) {
    let Some(sink) = sink() else {
        return;
    };
    let micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros());
    let line = format_line(micros, stage);
    if let Ok(mut file) = sink.lock()
        && let Err(err) = file.write_all(line.as_bytes())
    {
        tracing::debug!(error = %err, "perf trace write failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_line_is_tab_separated_micros_and_stage() {
        assert_eq!(
            format_line(1_700_000_000_123_456, "show_panel"),
            "1700000000123456\tshow_panel\n"
        );
    }

    #[test]
    fn mark_without_env_is_a_noop() {
        if std::env::var_os(PERF_TRACE_ENV_VAR).is_none() {
            mark("noop");
            assert!(sink().is_none());
        }
    }
}
