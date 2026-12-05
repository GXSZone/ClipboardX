//! Native macOS Apple Vision OCR (`VNRecognizeTextRequest`) executed via verified Xcode /
//! Command Line Tools `swift` with private temporary PNG staging and bounded timeout enforcement.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
#[cfg(any(target_os = "macos", test))]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cbx_model::OcrError;

#[cfg(target_os = "macos")]
const SWIFT_OCR_TIMEOUT: Duration = Duration::from_secs(20);
const SWIFT_WAIT_POLL_INTERVAL: Duration = Duration::from_millis(20);

static TEMP_VISION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Builds the Apple Vision `VNRecognizeTextRequest` script, prepending an optional sanitized
/// language hint ahead of the default `["zh-Hans", "zh-Hant", "en-US"]` recognition list.
pub fn build_vision_swift_script(lang_hint: Option<&str>) -> String {
    let mut langs = Vec::with_capacity(4);
    if let Some(raw) = lang_hint {
        let cleaned: String = raw
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(24)
            .collect();
        if !cleaned.is_empty() {
            langs.push(cleaned);
        }
    }
    for default_lang in ["zh-Hans", "zh-Hant", "en-US"] {
        if !langs.iter().any(|l| l.eq_ignore_ascii_case(default_lang)) {
            langs.push(default_lang.to_owned());
        }
    }
    let formatted_langs = langs
        .iter()
        .map(|l| format!("\"{l}\""))
        .collect::<Vec<_>>()
        .join(", ");

    format!(
        r#"
import Foundation
import Vision
import AppKit

guard CommandLine.arguments.count > 1 else {{ exit(2) }}
let path = CommandLine.arguments[1]
guard let img = NSImage(contentsOfFile: path),
      let tiff = img.tiffRepresentation,
      let rep = NSBitmapImageRep(data: tiff),
      let cgImg = rep.cgImage else {{ exit(3) }}

let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.usesLanguageCorrection = true
request.recognitionLanguages = [{formatted_langs}]

let handler = VNImageRequestHandler(cgImage: cgImg, options: [:])
try handler.perform([request])
let lines = (request.results ?? []).compactMap {{ $0.topCandidates(1).first?.string }}
print(lines.joined(separator: "\n"))
"#
    )
}

/// Validates a toolchain path line emitted by `xcode-select -p` or `xcrun --find swift`.
pub fn parse_existing_toolchain_path(stdout: &[u8], expect_dir: bool) -> Option<PathBuf> {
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

    #[cfg(any(target_os = "macos", test))]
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

#[cfg(target_os = "macos")]
mod imp {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, OnceLock};

    use cbx_model::{NativeOcrAvailability, OcrError};

    use super::{
        SWIFT_OCR_TIMEOUT, TempVisionPngGuard, build_vision_swift_script,
        parse_existing_toolchain_path, run_command_with_timeout,
    };

    static SWIFT_TOOLCHAIN_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

    fn probe_swift_toolchain_path() -> Option<PathBuf> {
        // Check active developer directory first via `xcode-select -p`, which exits non-zero
        // without triggering the macOS GUI Command Line Tools install dialog when absent.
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
        SWIFT_TOOLCHAIN_PATH
            .get_or_init(probe_swift_toolchain_path)
            .as_deref()
    }

    pub fn probe_native_ocr() -> NativeOcrAvailability {
        if resolved_swift_path().is_some() {
            NativeOcrAvailability::Available {
                short_name: Arc::from("macOS Vision OCR"),
            }
        } else {
            NativeOcrAvailability::Unsupported {
                reason: Arc::from("macOS Command Line Tools swift toolchain is not installed"),
            }
        }
    }

    pub fn run_native_ocr_png(
        png_bytes: &[u8],
        lang_hint: Option<&str>,
    ) -> Result<String, OcrError> {
        if png_bytes.is_empty() {
            return Err(OcrError::Inference("empty image buffer".to_owned()));
        }
        let Some(swift_path) = resolved_swift_path() else {
            return Err(OcrError::Unavailable(
                "macOS Command Line Tools swift toolchain is not installed".to_owned(),
            ));
        };

        let temp_png = TempVisionPngGuard::write_bytes(png_bytes)?;
        let script = build_vision_swift_script(lang_hint);
        let mut cmd = Command::new(swift_path);
        cmd.args(["-e", &script]).arg(temp_png.path());

        let output = run_command_with_timeout(&mut cmd, SWIFT_OCR_TIMEOUT)?;
        if !output.status.success() {
            let err_msg = String::from_utf8_lossy(&output.stderr);
            return Err(OcrError::Inference(format!(
                "Vision OCR exited with error: {}",
                err_msg.trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::sync::Arc;

    use cbx_model::{NativeOcrAvailability, OcrError};

    use super::{TempVisionPngGuard, run_command_with_timeout};

    pub fn probe_native_ocr() -> NativeOcrAvailability {
        let _ = (TempVisionPngGuard::write_bytes, run_command_with_timeout);
        NativeOcrAvailability::Unsupported {
            reason: Arc::from("Apple Vision OCR requires macOS host"),
        }
    }

    pub fn run_native_ocr_png(
        _png_bytes: &[u8],
        _lang_hint: Option<&str>,
    ) -> Result<String, OcrError> {
        Err(OcrError::Unavailable(
            "Apple Vision OCR requires macOS host".to_owned(),
        ))
    }
}

pub(crate) use imp::{probe_native_ocr, run_native_ocr_png};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_script_includes_sanitized_lang_hint_and_defaults() {
        let script = build_vision_swift_script(Some("ja-JP"));
        assert!(script.contains("VNRecognizeTextRequest"));
        assert!(script.contains("\"ja-JP\", \"zh-Hans\", \"zh-Hant\", \"en-US\""));

        let default_script = build_vision_swift_script(None);
        assert!(default_script.contains("\"zh-Hans\", \"zh-Hant\", \"en-US\""));
    }

    #[test]
    fn parse_toolchain_path_and_temp_png_guard_cleanup_work() {
        assert_eq!(parse_existing_toolchain_path(b"", true), None);
        let temp = std::env::temp_dir();
        let bytes = temp.to_string_lossy().as_bytes().to_vec();
        assert_eq!(parse_existing_toolchain_path(&bytes, true), Some(temp));

        let guard = TempVisionPngGuard::write_bytes(b"png-bytes");
        assert!(guard.is_ok());
        if let Ok(g) = guard {
            let p = g.path().to_path_buf();
            assert!(p.is_file());
            drop(g);
            assert!(!p.exists());
        }
    }
}
