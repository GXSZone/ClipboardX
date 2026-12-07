use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use clipboardx_model::{OcrError, OcrOutput, OcrProvider};
use serde::{Deserialize, Serialize};
use serde_json::json;

const DEFAULT_IDLE_RECLAIM: Duration = Duration::from_secs(60);
const DEFAULT_RAPIDOCR_READY_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_RPC_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_RAPIDOCR_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const WORKER_STDOUT_CHANNEL_BOUND: usize = 64;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static TEMP_PNG_SEQ: AtomicU64 = AtomicU64::new(1);

/// Wire protocol used to communicate with an external OCR child process over stdio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrPluginProtocol {
    #[default]
    JsonRpc,
    RapidOcrJson,
}

/// Metadata descriptor (`plugin.json`) placed at the root of each installed OCR plugin folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrPluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub protocol: OcrPluginProtocol,
}

/// Validates that `manifest.executable` is a strict relative path strictly confined inside
/// `install_dir` (blocking empty paths, absolute paths, drive prefixes, `..` / `.` traversal,
/// control characters, and symlink escapes).
pub fn validate_plugin_executable(
    install_dir: &Path,
    executable: &str,
) -> Result<PathBuf, OcrError> {
    let trimmed = executable.trim();
    if trimmed.is_empty() || trimmed != executable || executable.contains('\0') {
        return Err(OcrError::PluginInvalid(
            "plugin executable path must be a non-empty relative path".to_owned(),
        ));
    }

    let bytes = executable.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if Path::new(executable).is_absolute()
        || executable.starts_with('/')
        || executable.starts_with('\\')
        || has_drive_prefix
        || executable.contains(':')
    {
        return Err(OcrError::PluginInvalid(format!(
            "plugin executable must not be absolute or include a drive prefix: {executable}"
        )));
    }

    let mut normalized = PathBuf::new();
    let mut segment_count = 0usize;
    for segment in executable.split(['/', '\\']) {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(OcrError::PluginInvalid(format!(
                "plugin executable contains forbidden path segment: {executable}"
            )));
        }
        normalized.push(segment);
        segment_count += 1;
    }

    if segment_count == 0 {
        return Err(OcrError::PluginInvalid(
            "plugin executable path must not be empty".to_owned(),
        ));
    }

    let mut component_count = 0usize;
    for component in normalized.components() {
        match component {
            Component::Normal(_) => component_count += 1,
            _ => {
                return Err(OcrError::PluginInvalid(format!(
                    "plugin executable contains non-normal path component: {executable}"
                )));
            }
        }
    }

    if component_count == 0 {
        return Err(OcrError::PluginInvalid(
            "plugin executable path contains no normal components".to_owned(),
        ));
    }

    let resolved = install_dir.join(&normalized);
    if !resolved.starts_with(install_dir) {
        return Err(OcrError::PluginInvalid(format!(
            "plugin executable escapes install directory: {executable}"
        )));
    }

    if install_dir.exists()
        && resolved.exists()
        && let (Ok(canon_dir), Ok(canon_exe)) =
            (fs::canonicalize(install_dir), fs::canonicalize(&resolved))
        && !canon_exe.starts_with(&canon_dir)
    {
        return Err(OcrError::PluginInvalid(format!(
            "plugin executable symlink escapes install directory: {executable}"
        )));
    }

    Ok(resolved)
}

enum WorkerLineEvent {
    Line(String),
    Eof,
    IoError(String),
}

struct WarmWorker {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout_rx: Receiver<WorkerLineEvent>,
    last_used: Instant,
    next_id: u64,
}

impl Drop for WarmWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn is_executable_file_busy(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::ExecutableFileBusy || err.raw_os_error() == Some(26)
}

/// Retries `Command::spawn` across transient Linux `ETXTBSY` (`os error 26`) races that can occur
/// when another thread forks right after an executable script or extracted plugin was written.
fn spawn_with_etxtbsy_retry(cmd: &mut Command) -> Result<Child, OcrError> {
    const RETRY_DELAYS_MS: [u64; 5] = [10, 20, 40, 80, 120];
    let mut attempt = 0usize;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err) if is_executable_file_busy(&err) && attempt < RETRY_DELAYS_MS.len() => {
                thread::sleep(Duration::from_millis(RETRY_DELAYS_MS[attempt]));
                attempt += 1;
            }
            Err(err) => {
                return Err(OcrError::Unavailable(format!(
                    "spawn OCR plugin failed: {err}"
                )));
            }
        }
    }
}

fn spawn_stdout_reader(stdout: ChildStdout) -> Result<Receiver<WorkerLineEvent>, OcrError> {
    let (tx, rx) = mpsc::sync_channel::<WorkerLineEvent>(WORKER_STDOUT_CHANNEL_BOUND);
    thread::Builder::new()
        .name("clipboardx-ocr-stdout".to_owned())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(WorkerLineEvent::Eof);
                        break;
                    }
                    Ok(_) => {
                        if tx.send(WorkerLineEvent::Line(line)).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(WorkerLineEvent::IoError(err.to_string()));
                        break;
                    }
                }
            }
        })
        .map_err(|err| OcrError::Unavailable(format!("spawn OCR stdout reader failed: {err}")))?;
    Ok(rx)
}

fn recv_line_before(
    rx: &Receiver<WorkerLineEvent>,
    deadline: Instant,
) -> Result<WorkerLineEvent, OcrError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    match rx.recv_timeout(remaining) {
        Ok(event) => Ok(event),
        Err(RecvTimeoutError::Timeout) => {
            Err(OcrError::Inference("OCR worker timed out".to_owned()))
        }
        Err(RecvTimeoutError::Disconnected) => Ok(WorkerLineEvent::Eof),
    }
}

struct TempPngGuard {
    path: PathBuf,
}

impl TempPngGuard {
    fn write_bytes(bytes: &[u8]) -> Result<Self, OcrError> {
        let seq = TEMP_PNG_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("clipboardx_ocr_{}_{seq}.png", std::process::id()));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&path)
            .map_err(|err| OcrError::Inference(format!("create temp OCR image failed: {err}")))?;
        if let Err(err) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(OcrError::Inference(format!(
                "write temp OCR image failed: {err}"
            )));
        }
        Ok(Self { path })
    }
}

impl Drop for TempPngGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// External OCR engine communicating over newline-delimited JSON-RPC via stdio
/// with a warm worker pool and automatic 60-second idle reclamation.
pub struct JsonRpcOcrProvider {
    manifest: OcrPluginManifest,
    working_dir: PathBuf,
    worker: Mutex<Option<WarmWorker>>,
    ready_timeout: Duration,
    rpc_timeout: Duration,
    rapidocr_timeout: Duration,
}

impl JsonRpcOcrProvider {
    pub fn new(manifest: OcrPluginManifest, install_dir: PathBuf) -> Self {
        Self {
            manifest,
            working_dir: install_dir,
            worker: Mutex::new(None),
            ready_timeout: DEFAULT_RAPIDOCR_READY_TIMEOUT,
            rpc_timeout: DEFAULT_RPC_REQUEST_TIMEOUT,
            rapidocr_timeout: DEFAULT_RAPIDOCR_REQUEST_TIMEOUT,
        }
    }

    #[cfg(test)]
    fn with_timeouts(mut self, ready_timeout: Duration, request_timeout: Duration) -> Self {
        self.ready_timeout = ready_timeout;
        self.rpc_timeout = request_timeout;
        self.rapidocr_timeout = request_timeout;
        self
    }

    /// Reaps the warm worker subprocess if it has been idle longer than `max_idle`.
    pub fn reclaim_if_idle(&self, max_idle: Duration) {
        if let Ok(mut guard) = self.worker.lock()
            && let Some(w) = guard.as_ref()
            && w.last_used.elapsed() >= max_idle
        {
            *guard = None;
        }
    }

    fn spawn_worker(&self) -> Result<WarmWorker, OcrError> {
        let executable_path =
            validate_plugin_executable(&self.working_dir, &self.manifest.executable)?;
        if !executable_path.exists() {
            return Err(OcrError::Unavailable(format!(
                "OCR plugin binary not found: {}",
                executable_path.display()
            )));
        }

        let mut cmd = Command::new(&executable_path);
        cmd.args(&self.manifest.args)
            .current_dir(&self.working_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = spawn_with_etxtbsy_retry(&mut cmd)?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| OcrError::Unavailable("plugin stdin pipe missing".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| OcrError::Unavailable("plugin stdout pipe missing".to_owned()))?;

        let stdout_rx = match spawn_stdout_reader(stdout) {
            Ok(rx) => rx,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        };

        let worker = WarmWorker {
            child,
            stdin: BufWriter::new(stdin),
            stdout_rx,
            last_used: Instant::now(),
            next_id: 1,
        };

        if self.manifest.protocol == OcrPluginProtocol::RapidOcrJson {
            wait_for_rapidocr_ready(&worker.stdout_rx, self.ready_timeout)?;
        }

        Ok(worker)
    }
}

impl OcrProvider for JsonRpcOcrProvider {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    fn display_name(&self) -> &str {
        &self.manifest.name
    }

    fn is_available(&self) -> bool {
        validate_plugin_executable(&self.working_dir, &self.manifest.executable)
            .is_ok_and(|path| path.exists())
    }

    fn recognize_png(
        &self,
        png_bytes: &[u8],
        lang_hint: Option<&str>,
    ) -> Result<OcrOutput, OcrError> {
        if png_bytes.is_empty() {
            return Err(OcrError::Inference("empty image buffer".to_owned()));
        }

        let langs: Vec<&str> = match lang_hint {
            Some(hint) if !hint.trim().is_empty() => vec![hint.trim()],
            _ if !self.manifest.languages.is_empty() => {
                self.manifest.languages.iter().map(String::as_str).collect()
            }
            _ => vec!["zh", "en"],
        };

        let mut guard = self
            .worker
            .lock()
            .map_err(|_| OcrError::Inference("OCR worker lock poisoned".to_owned()))?;

        // Reclaim stale or exited workers before issuing the next request.
        if let Some(existing) = guard.as_mut() {
            let exited = existing.child.try_wait().ok().flatten().is_some();
            if exited || existing.last_used.elapsed() >= DEFAULT_IDLE_RECLAIM {
                *guard = None;
            }
        }

        if guard.is_none() {
            *guard = Some(self.spawn_worker()?);
        }

        let rpc_res = {
            let Some(worker) = guard.as_mut() else {
                return Err(OcrError::Unavailable(
                    "failed to allocate OCR worker".to_owned(),
                ));
            };
            match self.manifest.protocol {
                OcrPluginProtocol::JsonRpc => {
                    let temp_png = TempPngGuard::write_bytes(png_bytes)?;
                    send_rpc_request(
                        worker,
                        &self.manifest.id,
                        &temp_png.path,
                        &langs,
                        self.rpc_timeout,
                    )
                }
                OcrPluginProtocol::RapidOcrJson => send_rapidocr_json_request(
                    worker,
                    &self.manifest.id,
                    png_bytes,
                    self.rapidocr_timeout,
                ),
            }
        };

        if rpc_res.is_err() {
            // Drop potentially wedged worker so `Drop` kills/waits it and next call starts fresh.
            *guard = None;
        }
        rpc_res
    }
}

fn send_rpc_request(
    worker: &mut WarmWorker,
    plugin_id: &str,
    image_path: &Path,
    langs: &[&str],
    timeout: Duration,
) -> Result<OcrOutput, OcrError> {
    let req_id = worker.next_id;
    worker.next_id = req_id.saturating_add(1);

    let payload = json!({
        "id": req_id,
        "method": "ocr.recognize",
        "params": {
            "image_path": image_path.to_string_lossy(),
            "languages": langs,
        }
    });

    let mut line = serde_json::to_string(&payload)
        .map_err(|err| OcrError::Inference(format!("serialize RPC request: {err}")))?;
    line.push('\n');

    worker
        .stdin
        .write_all(line.as_bytes())
        .and_then(|()| worker.stdin.flush())
        .map_err(|err| OcrError::Inference(format!("write RPC request failed: {err}")))?;

    let deadline = Instant::now() + timeout;
    let resp_line = match recv_line_before(&worker.stdout_rx, deadline)? {
        WorkerLineEvent::Line(text) => text,
        WorkerLineEvent::Eof => {
            return Err(OcrError::Inference("OCR worker returned EOF".to_owned()));
        }
        WorkerLineEvent::IoError(err) => {
            return Err(OcrError::Inference(format!(
                "read RPC response failed: {err}"
            )));
        }
    };

    if resp_line.trim().is_empty() {
        return Err(OcrError::Inference("OCR worker returned EOF".to_owned()));
    }

    let resp: serde_json::Value = serde_json::from_str(resp_line.trim())
        .map_err(|err| OcrError::Inference(format!("invalid RPC JSON response: {err}")))?;

    if resp["id"].as_u64() != Some(req_id) {
        return Err(OcrError::Inference("RPC response id mismatch".to_owned()));
    }

    if let Some(err_obj) = resp.get("error").filter(|v| !v.is_null()) {
        let msg = err_obj["message"]
            .as_str()
            .unwrap_or("unknown plugin error")
            .to_owned();
        return Err(OcrError::Inference(msg));
    }

    worker.last_used = Instant::now();
    let text = resp["result"]["text"]
        .as_str()
        .ok_or_else(|| OcrError::Inference("missing result.text field in OCR response".to_owned()))?
        .trim()
        .to_owned();

    Ok(OcrOutput {
        full_text: text,
        provider_id: plugin_id.to_owned(),
    })
}

/// Drains startup banner lines from `RapidOCR-json` until the engine signals readiness
/// or the bounded startup timeout expires.
fn wait_for_rapidocr_ready(
    stdout_rx: &Receiver<WorkerLineEvent>,
    timeout: Duration,
) -> Result<(), OcrError> {
    let deadline = Instant::now() + timeout;
    let mut banner_lines = Vec::new();
    for _ in 0..64 {
        let line = match recv_line_before(stdout_rx, deadline)? {
            WorkerLineEvent::Line(text) => text,
            WorkerLineEvent::Eof => {
                let detail = banner_lines.join(" | ");
                return Err(OcrError::Unavailable(format!(
                    "RapidOCR exited before ready: {detail}"
                )));
            }
            WorkerLineEvent::IoError(err) => {
                return Err(OcrError::Unavailable(format!(
                    "read RapidOCR init failed: {err}"
                )));
            }
        };
        let trimmed = line.trim();
        if trimmed.contains("OCR init completed") {
            return Ok(());
        }
        if !trimmed.is_empty() && banner_lines.len() < 4 {
            banner_lines.push(trimmed.to_owned());
        }
    }
    Err(OcrError::Unavailable(
        "RapidOCR did not emit ready banner within 64 lines".to_owned(),
    ))
}

/// Sends an in-memory `{"image_base64": "..."}` request to `RapidOCR-json` over stdio,
/// avoiding writing sensitive screenshots to `%TEMP%` on disk.
fn send_rapidocr_json_request(
    worker: &mut WarmWorker,
    plugin_id: &str,
    png_bytes: &[u8],
    timeout: Duration,
) -> Result<OcrOutput, OcrError> {
    let b64 = encode_base64_standard(png_bytes);
    let payload = json!({ "image_base64": b64 });
    let mut line = serde_json::to_string(&payload)
        .map_err(|err| OcrError::Inference(format!("serialize RapidOCR request: {err}")))?;
    line.push('\n');

    worker
        .stdin
        .write_all(line.as_bytes())
        .and_then(|()| worker.stdin.flush())
        .map_err(|err| OcrError::Inference(format!("write RapidOCR request failed: {err}")))?;

    let deadline = Instant::now() + timeout;
    let mut resp_line = String::new();
    for _ in 0..16 {
        resp_line = match recv_line_before(&worker.stdout_rx, deadline)? {
            WorkerLineEvent::Line(text) => text,
            WorkerLineEvent::Eof => {
                return Err(OcrError::Inference(
                    "RapidOCR worker returned EOF".to_owned(),
                ));
            }
            WorkerLineEvent::IoError(err) => {
                return Err(OcrError::Inference(format!(
                    "read RapidOCR response failed: {err}"
                )));
            }
        };
        if resp_line.trim_start().starts_with('{') {
            break;
        }
    }

    let trimmed = resp_line.trim();
    if trimmed.is_empty() {
        return Err(OcrError::Inference(
            "RapidOCR worker returned empty output".to_owned(),
        ));
    }

    let resp: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|err| OcrError::Inference(format!("invalid RapidOCR JSON response: {err}")))?;

    worker.last_used = Instant::now();
    let code = resp["code"].as_i64().unwrap_or(-1);
    match code {
        100 => {
            let mut lines = Vec::new();
            if let Some(items) = resp["data"].as_array() {
                for entry in items {
                    if let Some(t) = entry["text"].as_str() {
                        let clean = t.trim();
                        if !clean.is_empty() {
                            lines.push(clean);
                        }
                    }
                }
            }
            Ok(OcrOutput {
                full_text: lines.join("\n"),
                provider_id: plugin_id.to_owned(),
            })
        }
        101 => Ok(OcrOutput {
            full_text: String::new(),
            provider_id: plugin_id.to_owned(),
        }),
        other => {
            let msg = resp["data"]
                .as_str()
                .unwrap_or("RapidOCR recognition error")
                .to_owned();
            Err(OcrError::Inference(format!("RapidOCR code {other}: {msg}")))
        }
    }
}

fn encode_base64_standard(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_test_dir(prefix: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(fs::create_dir_all(&dir).is_ok());
        dir
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        assert!(fs::set_permissions(path, fs::Permissions::from_mode(0o755)).is_ok());
    }

    #[test]
    fn validate_plugin_executable_blocks_absolute_and_traversal_paths() {
        let base = make_test_dir("clipboardx_validate_exe");
        assert!(validate_plugin_executable(&base, "RapidOCR-json.exe").is_ok());
        assert!(validate_plugin_executable(&base, "bin/runner.exe").is_ok());

        for bad in [
            "",
            "   ",
            " runner.exe ",
            "/bin/sh",
            "\\Windows\\System32\\cmd.exe",
            "C:\\Windows\\System32\\cmd.exe",
            "C:cmd.exe",
            "../escape.exe",
            "..\\escape.exe",
            "bin/../../escape.exe",
            "./runner.exe",
            "bin/./runner.exe",
            "runner\0.exe",
            "bin//runner.exe",
        ] {
            assert!(
                validate_plugin_executable(&base, bad).is_err(),
                "expected invalid executable path to be rejected: {bad:?}"
            );
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn json_rpc_provider_rejects_escaped_executable_path() {
        let dir = make_test_dir("clipboardx_rpc_escape");
        let manifest = OcrPluginManifest {
            id: "evil.rpc".to_owned(),
            name: "Evil".to_owned(),
            version: "0.1.0".to_owned(),
            description: "Escape test".to_owned(),
            executable: "../outside.exe".to_owned(),
            args: Vec::new(),
            languages: vec!["en".to_owned()],
            protocol: OcrPluginProtocol::JsonRpc,
        };
        let provider = JsonRpcOcrProvider::new(manifest, dir.clone());
        assert!(!provider.is_available());
        let err = provider.recognize_png(b"fake-png", None);
        assert!(matches!(err, Err(OcrError::PluginInvalid(_))));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_png_guard_generates_unique_paths_and_cleans_up() {
        let g1 = TempPngGuard::write_bytes(b"png-1");
        let g2 = TempPngGuard::write_bytes(b"png-2");
        assert!(g1.is_ok());
        assert!(g2.is_ok());
        if let (Ok(g1), Ok(g2)) = (g1, g2) {
            assert_ne!(g1.path, g2.path);
            let p1 = g1.path.clone();
            let p2 = g2.path.clone();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&p1)
                    .ok()
                    .map(|m| m.permissions().mode() & 0o777);
                assert_eq!(mode, Some(0o600));
            }
            drop(g1);
            drop(g2);
            assert!(!p1.exists());
            assert!(!p2.exists());
        }
    }

    #[test]
    fn json_rpc_provider_reuses_warm_worker_and_reclaims_idle() {
        let dir = make_test_dir("clipboardx_rpc_test");

        #[cfg(target_os = "windows")]
        let (exe_name, args) = {
            let script = dir.join("mock_ocr.cmd");
            // Pure cmd.exe loop avoids PowerShell/.NET cold-start latency on busy Windows CI VMs.
            let code = "@echo off\r\nsetlocal enabledelayedexpansion\r\nset n=0\r\n:loop\r\nset \"line=\"\r\nset /p \"line=\"\r\nif not defined line goto :eof\r\nset /a n+=1\r\necho {\"id\":!n!,\"result\":{\"text\":\"hello-ocr-!n!\"}}\r\ngoto loop\r\n";
            assert!(fs::write(&script, code).is_ok());
            ("mock_ocr.cmd".to_owned(), Vec::new())
        };

        #[cfg(not(target_os = "windows"))]
        let (exe_name, args) = {
            let script = dir.join("mock_ocr.sh");
            let code = "#!/bin/sh\nwhile IFS= read -r line; do\n  id=$(echo \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n  echo \"{\\\"id\\\":$id,\\\"result\\\":{\\\"text\\\":\\\"hello-ocr-$id\\\"}}\"\ndone\n";
            assert!(fs::write(&script, code).is_ok());
            make_executable(&script);
            ("mock_ocr.sh".to_owned(), Vec::new())
        };

        let manifest = OcrPluginManifest {
            id: "mock.rpc.ocr".to_owned(),
            name: "Mock RPC OCR".to_owned(),
            version: "0.1.0".to_owned(),
            description: "Test worker".to_owned(),
            executable: exe_name,
            args,
            languages: vec!["en".to_owned()],
            protocol: OcrPluginProtocol::JsonRpc,
        };

        let provider = JsonRpcOcrProvider::new(manifest, dir.clone());
        assert!(provider.is_available());

        let first = provider.recognize_png(b"fake-png", Some("en"));
        assert_eq!(
            first.as_ref().ok().map(|o| o.full_text.as_str()),
            Some("hello-ocr-1")
        );

        let second = provider.recognize_png(b"fake-png", None);
        assert_eq!(
            second.as_ref().ok().map(|o| o.full_text.as_str()),
            Some("hello-ocr-2")
        );

        provider.reclaim_if_idle(Duration::ZERO);
        let third = provider.recognize_png(b"fake-png", None);
        // After reclaiming idle worker, sequence restarts cleanly at id 1.
        assert_eq!(
            third.as_ref().ok().map(|o| o.full_text.as_str()),
            Some("hello-ocr-1")
        );

        drop(provider);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rapidocr_json_provider_parses_init_banner_and_codes() {
        let dir = make_test_dir("clipboardx_rapid_test");

        #[cfg(target_os = "windows")]
        let (exe_name, args) = {
            let script = dir.join("mock_rapid.cmd");
            // Pure cmd.exe script avoids PowerShell/.NET cold-start timeouts (>15s on loaded CI VMs).
            let code = "@echo off\r\necho RapidOCR-json v0.2.0\r\necho OCR init completed.\r\nset /p _line1=\r\necho {\"code\":100,\"data\":[{\"text\":\"line-one\"},{\"text\":\"line-two\"}]}\r\nset /p _line2=\r\necho {\"code\":101,\"data\":\"No text found\"}\r\n";
            assert!(fs::write(&script, code).is_ok());
            ("mock_rapid.cmd".to_owned(), Vec::new())
        };

        #[cfg(not(target_os = "windows"))]
        let (exe_name, args) = {
            let script = dir.join("mock_rapid.sh");
            let code = "#!/bin/sh\necho 'OCR init completed.'\nn=0\nwhile IFS= read -r line; do\n  n=$((n+1))\n  if [ \"$n\" -eq 1 ]; then\n    echo '{\"code\":100,\"data\":[{\"text\":\"line-one\"},{\"text\":\"line-two\"}]}'\n  else\n    echo '{\"code\":101,\"data\":\"No text found\"}'\n  fi\ndone\n";
            assert!(fs::write(&script, code).is_ok());
            make_executable(&script);
            ("mock_rapid.sh".to_owned(), Vec::new())
        };

        let manifest = OcrPluginManifest {
            id: "rapidocr.onnx".to_owned(),
            name: "RapidOCR ONNX".to_owned(),
            version: "0.2.0".to_owned(),
            description: "RapidOCR-json test".to_owned(),
            executable: exe_name,
            args,
            languages: vec!["zh".to_owned(), "en".to_owned()],
            protocol: OcrPluginProtocol::RapidOcrJson,
        };

        let provider = JsonRpcOcrProvider::new(manifest, dir.clone());
        let hit = provider.recognize_png(b"fake-png", None);
        assert_eq!(
            hit.as_ref().ok().map(|o| o.full_text.as_str()),
            Some("line-one\nline-two")
        );

        let empty = provider.recognize_png(b"fake-png", None);
        assert_eq!(empty.as_ref().ok().map(|o| o.full_text.as_str()), Some(""));

        drop(provider);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_rpc_worker_timeout_reaps_wedged_child_and_releases_lock() {
        let dir = make_test_dir("clipboardx_rpc_timeout");

        #[cfg(target_os = "windows")]
        let exe_name = {
            let script = dir.join("hang_ocr.cmd");
            let code = "@echo off\r\nset /p _first=\r\nset /p _second=\r\n";
            assert!(fs::write(&script, code).is_ok());
            "hang_ocr.cmd".to_owned()
        };

        #[cfg(not(target_os = "windows"))]
        let exe_name = {
            let script = dir.join("hang_ocr.sh");
            let code = "#!/bin/sh\nsleep 30\n";
            assert!(fs::write(&script, code).is_ok());
            make_executable(&script);
            "hang_ocr.sh".to_owned()
        };

        let manifest = OcrPluginManifest {
            id: "hang.rpc.ocr".to_owned(),
            name: "Hang RPC".to_owned(),
            version: "0.1.0".to_owned(),
            description: "Timeout test".to_owned(),
            executable: exe_name,
            args: Vec::new(),
            languages: vec!["en".to_owned()],
            protocol: OcrPluginProtocol::JsonRpc,
        };

        let provider = JsonRpcOcrProvider::new(manifest, dir.clone())
            .with_timeouts(Duration::from_millis(300), Duration::from_millis(300));

        let started = Instant::now();
        let res = provider.recognize_png(b"fake-png", None);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timed-out worker blocked longer than expected: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(res, Err(OcrError::Inference(ref msg)) if msg == "OCR worker timed out"),
            "unexpected timeout result: {res:?}"
        );
        // Mutex must be unlocked and wedged worker cleared.
        let cleared = provider.worker.lock().ok().is_some_and(|g| g.is_none());
        assert!(cleared);

        drop(provider);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rapidocr_init_timeout_reaps_child_without_deadlock() {
        let dir = make_test_dir("clipboardx_rapid_timeout");

        #[cfg(target_os = "windows")]
        let exe_name = {
            let script = dir.join("hang_rapid.cmd");
            let code = "@echo off\r\nset /p _wait=\r\n";
            assert!(fs::write(&script, code).is_ok());
            "hang_rapid.cmd".to_owned()
        };

        #[cfg(not(target_os = "windows"))]
        let exe_name = {
            let script = dir.join("hang_rapid.sh");
            let code = "#!/bin/sh\nsleep 30\n";
            assert!(fs::write(&script, code).is_ok());
            make_executable(&script);
            "hang_rapid.sh".to_owned()
        };

        let manifest = OcrPluginManifest {
            id: "hang.rapid.ocr".to_owned(),
            name: "Hang Rapid".to_owned(),
            version: "0.1.0".to_owned(),
            description: "Init timeout test".to_owned(),
            executable: exe_name,
            args: Vec::new(),
            languages: vec!["zh".to_owned()],
            protocol: OcrPluginProtocol::RapidOcrJson,
        };

        let provider = JsonRpcOcrProvider::new(manifest, dir.clone())
            .with_timeouts(Duration::from_millis(300), Duration::from_millis(300));

        let started = Instant::now();
        let res = provider.recognize_png(b"fake-png", None);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "RapidOCR init timeout took too long: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(res, Err(OcrError::Inference(ref msg)) if msg == "OCR worker timed out"),
            "unexpected init timeout result: {res:?}"
        );

        drop(provider);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rapidocr_request_timeout_reaps_wedged_child_after_ready() {
        let dir = make_test_dir("clipboardx_rapid_req_timeout");

        #[cfg(target_os = "windows")]
        let exe_name = {
            let script = dir.join("hang_rapid_req.cmd");
            let code =
                "@echo off\r\necho OCR init completed.\r\nset /p _req=\r\nset /p _stall=\r\n";
            assert!(fs::write(&script, code).is_ok());
            "hang_rapid_req.cmd".to_owned()
        };

        #[cfg(not(target_os = "windows"))]
        let exe_name = {
            let script = dir.join("hang_rapid_req.sh");
            let code = "#!/bin/sh\necho 'OCR init completed.'\nIFS= read -r _req\nsleep 30\n";
            assert!(fs::write(&script, code).is_ok());
            make_executable(&script);
            "hang_rapid_req.sh".to_owned()
        };

        let manifest = OcrPluginManifest {
            id: "hang.rapid.req".to_owned(),
            name: "Hang Rapid Req".to_owned(),
            version: "0.2.0".to_owned(),
            description: "Request timeout test".to_owned(),
            executable: exe_name,
            args: Vec::new(),
            languages: vec!["zh".to_owned()],
            protocol: OcrPluginProtocol::RapidOcrJson,
        };

        let provider = JsonRpcOcrProvider::new(manifest, dir.clone())
            .with_timeouts(Duration::from_secs(3), Duration::from_millis(300));

        let started = Instant::now();
        let res = provider.recognize_png(b"fake-png", None);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "RapidOCR request timeout took too long: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(res, Err(OcrError::Inference(ref msg)) if msg == "OCR worker timed out"),
            "unexpected request timeout result: {res:?}"
        );
        let cleared = provider.worker.lock().ok().is_some_and(|g| g.is_none());
        assert!(cleared);

        drop(provider);
        let _ = fs::remove_dir_all(&dir);
    }
}
