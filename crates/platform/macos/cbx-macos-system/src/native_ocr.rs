//! Native macOS Vision OCR provider (`MacosNativeOcrProvider`).
//!
//! Probes the active developer directory via `/usr/bin/xcode-select -p` (preventing unwanted GUI
//! Command Line Tools install dialogs on clean systems), resolves `swift` via `/usr/bin/xcrun`,
//! stages temporary PNG files with `0o600` permissions and RAII cleanup, and enforces a 20-second
//! child execution timeout.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cbx_model::{OcrError, OcrOutput, OcrProvider};

const SWIFT_OCR_TIMEOUT: Duration = Duration::from_secs(20);
const SWIFT_WAIT_POLL_INTERVAL: Duration = Duration::from_millis(20);

static TEMP_VISION_SEQ: AtomicU64 = AtomicU64::new(1);
static SWIFT_TOOLCHAIN_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

const VISION_SWIFT_SCRIPT: &str = r#"
import Foundation
import Vision
import AppKit

guard CommandLine.arguments.count > 1 else { exit(2) }
let path = CommandLine.arguments[1]
guard let img = NSImage(contentsOfFile: path),
      let tiff = img.tiffRepresentation,
      let rep = NSBitmapImageRep(data: tiff),
      let cgImg = rep.cgImage else { exit(3) }

let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.usesLanguageCorrection = true
request.recognitionLanguages = ["zh-Hans", "zh-Hant", "en-US"]

let handler = VNImageRequestHandler(cgImage: cgImg, options: [:])
try handler.perform([request])
let lines = (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
print(lines.joined(separator: "\n"))
"#;

/// Native macOS OCR provider invoking the system Vision framework via verified Xcode or
/// Command Line Tools `swift`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosNativeOcrProvider;

impl MacosNativeOcrProvider {
    pub const fn new() -> Self {
        Self
    }
}

pub(crate) fn parse_existing_toolchain_path(stdout: &[u8], expect_dir: bool) -> Option<PathBuf> {
    let raw = String::from_utf8_lossy(stdout);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    let valid = if expect_dir {
        path.is_dir()
    } else {
        path.is_file()
    };
    valid.then_some(path)
}

fn probe_swift_toolchain_path() -> Option<PathBuf> {
    let dev_dir_out = Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !dev_dir_out.status.success() {
        return None;
    }
    parse_existing_toolchain_path(&dev_dir_out.stdout, true)?;

    let swift_out = Command::new("/usr/bin/xcrun")
        .args(["--find", "swift"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !swift_out.status.success() {
        return None;
    }
    parse_existing_toolchain_path(&swift_out.stdout, false)
}

fn resolved_swift_path() -> Option<&'static Path> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    SWIFT_TOOLCHAIN_PATH
        .get_or_init(probe_swift_toolchain_path)
        .as_deref()
}

struct TempVisionPngGuard {
    path: PathBuf,
}

impl TempVisionPngGuard {
    fn write_bytes(bytes: &[u8]) -> Result<Self, OcrError> {
        let seq = TEMP_VISION_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "clipboardx_vision_{}_{seq}.png",
            std::process::id()
        ));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&path)
            .map_err(|err| OcrError::Inference(format!("create temp PNG failed: {err}")))?;
        if let Err(err) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(OcrError::Inference(format!("write temp PNG failed: {err}")));
        }
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempVisionPngGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn spawn_pipe_collector<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut reader) = pipe {
            let _ = reader.read_to_end(&mut buf);
        }
        buf
    })
}

fn run_command_with_timeout(cmd: &mut Command, timeout: Duration) -> Result<Output, OcrError> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| OcrError::Unavailable(format!("spawn swift Vision OCR failed: {err}")))?;

    let stdout_handle = spawn_pipe_collector(child.stdout.take());
    let stderr_handle = spawn_pipe_collector(child.stderr.take());

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(OcrError::Inference("macOS Vision OCR timed out".to_owned()));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                thread::sleep(remaining.min(SWIFT_WAIT_POLL_INTERVAL));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(OcrError::Inference(format!(
                    "wait for swift Vision OCR failed: {err}"
                )));
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

impl OcrProvider for MacosNativeOcrProvider {
    fn id(&self) -> &str {
        "native.macos.vision"
    }

    fn display_name(&self) -> &str {
        "macOS Vision OCR"
    }

    fn is_available(&self) -> bool {
        resolved_swift_path().is_some()
    }

    fn recognize_png(
        &self,
        png_bytes: &[u8],
        _lang_hint: Option<&str>,
    ) -> Result<OcrOutput, OcrError> {
        if png_bytes.is_empty() {
            return Err(OcrError::Inference("empty image buffer".to_owned()));
        }
        let Some(swift_path) = resolved_swift_path() else {
            return Err(OcrError::Unavailable(
                "macOS Command Line Tools swift toolchain is not installed".to_owned(),
            ));
        };

        let temp_png = TempVisionPngGuard::write_bytes(png_bytes)?;
        let mut cmd = Command::new(swift_path);
        cmd.args(["-e", VISION_SWIFT_SCRIPT]).arg(temp_png.path());

        let output = run_command_with_timeout(&mut cmd, SWIFT_OCR_TIMEOUT)?;
        if !output.status.success() {
            let err_msg = String::from_utf8_lossy(&output.stderr);
            return Err(OcrError::Inference(format!(
                "Vision OCR exited with error: {}",
                err_msg.trim()
            )));
        }

        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Ok(OcrOutput {
            full_text: text,
            provider_id: self.id().to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_existing_toolchain_path_validates_kind_and_emptiness() {
        assert_eq!(parse_existing_toolchain_path(b"", true), None);
        assert_eq!(parse_existing_toolchain_path(b"   \n", false), None);
        assert_eq!(
            parse_existing_toolchain_path(b"/nonexistent/clipboardx/path\n", true),
            None
        );

        let temp = std::env::temp_dir();
        let bytes = temp.to_string_lossy().as_bytes().to_vec();
        assert_eq!(parse_existing_toolchain_path(&bytes, true), Some(temp));
    }

    #[test]
    fn temp_vision_png_guard_sets_private_permissions_and_cleans_up() {
        let g1 = TempVisionPngGuard::write_bytes(b"vision-png-1");
        let g2 = TempVisionPngGuard::write_bytes(b"vision-png-2");
        assert!(g1.is_ok());
        assert!(g2.is_ok());
        if let (Ok(g1), Ok(g2)) = (g1, g2) {
            assert_ne!(g1.path(), g2.path());
            let p1 = g1.path().to_path_buf();
            let p2 = g2.path().to_path_buf();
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

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_kills_stalled_subprocess() {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("30");
        let started = Instant::now();
        let res = run_command_with_timeout(&mut cmd, Duration::from_millis(200));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(
            res,
            Err(OcrError::Inference(ref msg)) if msg == "macOS Vision OCR timed out"
        ));
    }
}
