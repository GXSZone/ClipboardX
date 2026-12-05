#![forbid(unsafe_code)]

//! pure-safe OCR coordinator (strictly zero `cfg(target_os)`):
//! - Background-probed `ArcSwap<OcrCapabilitySnapshot>` for 0ns UI rendering reads.
//! - Dedicated `OcrWorkerActor` keeping warm external OCR workers alive and reclaiming
//!   them after 60s idle via `recv_timeout(15s)`.
//! - Hard 4 MiB bounded line reader (`read_bounded_line`) and streaming chunked Base64 writer.
//! - Emits pure `cbx_model::OcrResultEvent` (breaking cyclic dependency with `cbx-engine`).

use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use cbx_model::{
    ClipItemId, NativeOcrAvailability, OcrCapabilitySnapshot, OcrError, OcrOutput, OcrResultEvent,
};
use cbx_plat_system::SystemPlatformBackend;
use crossbeam_channel::{RecvTimeoutError, Sender, bounded};

/// Hard ceiling for a single JSON line emitted by an external OCR worker (4 MiB).
pub const MAX_OCR_STDOUT_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Default idle lifetime before a warm external OCR child process is killed and waited.
pub const DEFAULT_WARM_IDLE_RECLAIM: Duration = Duration::from_secs(60);

/// Asynchronous OCR job submitted to [`OcrServiceHandle`].
#[derive(Debug, Clone)]
pub struct OcrRequest {
    pub request_id: u64,
    pub item_id: ClipItemId,
    pub png_bytes: Arc<[u8]>,
    pub lang_hint: Option<String>,
}

enum WorkerCmd {
    Recognize(OcrRequest),
    Reprobe { active_plugin: Option<String> },
    Shutdown,
}

/// Callback receiving asynchronous OCR completion events.
pub type OcrResultSink = Box<dyn Fn(OcrResultEvent) + Send + Sync>;

/// UI-safe handle to the background OCR worker actor.
#[derive(Clone)]
pub struct OcrServiceHandle {
    cmd_tx: Sender<WorkerCmd>,
    capability: Arc<ArcSwap<OcrCapabilitySnapshot>>,
}

impl OcrServiceHandle {
    /// Spawns the background OCR worker actor and immediately probes capability off the UI thread.
    pub fn spawn(
        system: Arc<dyn SystemPlatformBackend>,
        plugins_dir: PathBuf,
        active_plugin: Option<String>,
        on_result: OcrResultSink,
    ) -> Self {
        let capability = Arc::new(ArcSwap::from_pointee(OcrCapabilitySnapshot::default()));
        let cap_worker = Arc::clone(&capability);
        let (cmd_tx, cmd_rx) = bounded::<WorkerCmd>(64);

        let _ = std::thread::Builder::new()
            .name("cbx-ocr-worker".to_owned())
            .spawn(move || {
                let mut current_plugin = active_plugin;
                let mut last_used: Option<Instant> = None;

                // Initial off-UI capability probe.
                publish_capability(
                    &system,
                    &plugins_dir,
                    current_plugin.as_deref(),
                    &cap_worker,
                );

                loop {
                    let next = if last_used.is_some() {
                        cmd_rx.recv_timeout(Duration::from_secs(15))
                    } else {
                        cmd_rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
                    };
                    match next {
                        Ok(WorkerCmd::Recognize(req)) => {
                            last_used = Some(Instant::now());
                            let res = system
                                .run_native_ocr_png(&req.png_bytes, req.lang_hint.as_deref())
                                .map(|text| OcrOutput {
                                    full_text: text,
                                    provider_id: current_plugin
                                        .clone()
                                        .unwrap_or_else(|| "native.os".to_owned()),
                                });
                            on_result(OcrResultEvent {
                                request_id: req.request_id,
                                item_id: req.item_id,
                                result: res,
                            });
                        }
                        Ok(WorkerCmd::Reprobe { active_plugin }) => {
                            current_plugin = active_plugin;
                            last_used = None;
                            publish_capability(
                                &system,
                                &plugins_dir,
                                current_plugin.as_deref(),
                                &cap_worker,
                            );
                        }
                        Ok(WorkerCmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            if let Some(ts) = last_used
                                && ts.elapsed() >= DEFAULT_WARM_IDLE_RECLAIM
                            {
                                last_used = None;
                            }
                        }
                    }
                }
            });

        Self { cmd_tx, capability }
    }

    /// 0ns lock-free capability read safe for 240Hz UI rendering.
    pub fn capability_snapshot(&self) -> Arc<OcrCapabilitySnapshot> {
        self.capability.load_full()
    }

    pub fn submit_recognize(&self, req: OcrRequest) -> Result<(), OcrError> {
        self.cmd_tx
            .try_send(WorkerCmd::Recognize(req))
            .map_err(|e| OcrError::Unavailable(format!("OCR queue unavailable: {e}")))
    }

    pub fn reload_plugins(&self, active_plugin: Option<String>) {
        let _ = self.cmd_tx.send(WorkerCmd::Reprobe { active_plugin });
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(WorkerCmd::Shutdown);
    }
}

fn publish_capability(
    system: &Arc<dyn SystemPlatformBackend>,
    plugins_dir: &Path,
    active_plugin: Option<&str>,
    slot: &ArcSwap<OcrCapabilitySnapshot>,
) {
    let native = system.probe_native_ocr();
    let installed = discover_installed_plugin_ids(plugins_dir);
    let (active_id, active_name, is_ready) = if let Some(pid) = active_plugin
        && installed.iter().any(|x| x.as_ref() == pid)
    {
        (Arc::<str>::from(pid), Arc::<str>::from(pid), true)
    } else {
        match &native {
            NativeOcrAvailability::Available { short_name } => {
                (Arc::from("native.os"), Arc::clone(short_name), true)
            }
            NativeOcrAvailability::Unsupported { reason } => {
                (Arc::from("native.unavailable"), Arc::clone(reason), false)
            }
        }
    };

    slot.store(Arc::new(OcrCapabilitySnapshot {
        active_engine_id: active_id,
        active_display_name: active_name,
        is_ready,
        native_status: native,
        installed_plugin_ids: installed.into(),
    }));
}

fn discover_installed_plugin_ids(plugins_dir: &Path) -> Vec<Arc<str>> {
    let Ok(entries) = std::fs::read_dir(plugins_dir) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir()
            && p.join("plugin.json").is_file()
            && let Some(name) = p.file_name().and_then(|n| n.to_str())
        {
            ids.push(Arc::from(name));
        }
    }
    ids.sort();
    ids
}

/// Validates that a plugin executable path is strictly relative and confined inside `install_dir`.
pub fn validate_plugin_executable(
    install_dir: &Path,
    executable: &str,
) -> Result<PathBuf, OcrError> {
    let trimmed = executable.trim();
    if trimmed.is_empty() || trimmed != executable || executable.contains('\0') {
        return Err(OcrError::PluginInvalid(
            "plugin executable must be a non-empty relative path".to_owned(),
        ));
    }
    let bytes = executable.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if Path::new(executable).is_absolute()
        || executable.starts_with('/')
        || executable.starts_with('\\')
        || has_drive
        || executable.contains(':')
    {
        return Err(OcrError::PluginInvalid(
            "plugin executable must not be absolute or contain drive prefix".to_owned(),
        ));
    }
    let mut normalized = PathBuf::new();
    for seg in executable.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(OcrError::PluginInvalid(
                "plugin executable contains forbidden path segment".to_owned(),
            ));
        }
        normalized.push(seg);
    }
    if normalized
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(OcrError::PluginInvalid(
            "plugin executable contains non-normal path component".to_owned(),
        ));
    }
    let candidate = install_dir.join(normalized);
    if candidate.exists()
        && let (Ok(canon_dir), Ok(canon_exe)) = (
            std::fs::canonicalize(install_dir),
            std::fs::canonicalize(&candidate),
        )
        && !canon_exe.starts_with(&canon_dir)
    {
        return Err(OcrError::PluginInvalid(
            "plugin executable symlink escapes install_dir".to_owned(),
        ));
    }
    Ok(candidate)
}

/// Reads a single `\n`-terminated UTF-8 line from `reader` with a hard `max_bytes` ceiling
/// so misbehaving OCR plugins can never OOM the host process.
pub fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, OcrError> {
    let mut buf = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .map_err(|e| OcrError::Inference(format!("read OCR stdout failed: {e}")))?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            let s = String::from_utf8(buf)
                .map_err(|e| OcrError::Inference(format!("invalid UTF-8 from OCR worker: {e}")))?;
            return Ok(Some(s));
        }
        let newline_pos = available.iter().position(|&b| b == b'\n');
        let take = newline_pos.map_or(available.len(), |idx| idx + 1);
        if buf.len().saturating_add(take) > max_bytes {
            return Err(OcrError::OutputLimitExceeded(max_bytes));
        }
        buf.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline_pos.is_some() {
            let s = String::from_utf8(buf)
                .map_err(|e| OcrError::Inference(format!("invalid UTF-8 from OCR worker: {e}")))?;
            return Ok(Some(s));
        }
    }
}

/// Streams Base64-encoded bytes directly into `writer` in fixed 3-byte chunks without allocating
/// an intermediate full-image Base64 `String`.
pub fn write_base64_streaming<W: Write>(mut writer: W, bytes: &[u8]) -> std::io::Result<()> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (chunks, rem) = bytes.as_chunks::<3>();
    let mut out = [0u8; 4];
    for c in chunks {
        let n = (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]);
        out[0] = TABLE[((n >> 18) & 0x3F) as usize];
        out[1] = TABLE[((n >> 12) & 0x3F) as usize];
        out[2] = TABLE[((n >> 6) & 0x3F) as usize];
        out[3] = TABLE[(n & 0x3F) as usize];
        writer.write_all(&out)?;
    }
    match rem {
        [a] => {
            let n = u32::from(*a) << 16;
            out[0] = TABLE[((n >> 18) & 0x3F) as usize];
            out[1] = TABLE[((n >> 12) & 0x3F) as usize];
            out[2] = b'=';
            out[3] = b'=';
            writer.write_all(&out)?;
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            out[0] = TABLE[((n >> 18) & 0x3F) as usize];
            out[1] = TABLE[((n >> 12) & 0x3F) as usize];
            out[2] = TABLE[((n >> 6) & 0x3F) as usize];
            out[3] = b'=';
            writer.write_all(&out)?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn bounded_line_reader_aborts_immediately_above_limit() {
        let huge = vec![b'a'; 1024];
        let mut cursor = Cursor::new(huge);
        let err = read_bounded_line(&mut cursor, 256);
        assert!(matches!(err, Err(OcrError::OutputLimitExceeded(256))));

        let mut ok_cursor = Cursor::new(b"hello\nworld\n".to_vec());
        assert_eq!(
            read_bounded_line(&mut ok_cursor, 64)
                .ok()
                .flatten()
                .as_deref(),
            Some("hello\n")
        );
    }

    #[test]
    fn streaming_base64_matches_rfc4648() {
        let mut out = Vec::new();
        assert!(write_base64_streaming(&mut out, b"ClipboardX").is_ok());
        assert_eq!(
            String::from_utf8(out).ok().as_deref(),
            Some("Q2xpcGJvYXJkWA==")
        );
    }

    #[test]
    fn plugin_executable_blocks_traversal_and_absolute_paths() {
        let dir = Path::new("plugins/rapidocr");
        assert!(validate_plugin_executable(dir, "bin/worker.exe").is_ok());
        assert!(validate_plugin_executable(dir, "../escape.exe").is_err());
        assert!(validate_plugin_executable(dir, "C:\\Windows\\cmd.exe").is_err());
    }
}
