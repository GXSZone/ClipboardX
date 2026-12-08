//! Pure-safe Linux Wayland [`ClipboardBackend`] implementation with zero third-party clipboard crate.
//!
//! Uses bounded, timeout-guarded `wl-paste` / `wl-copy` data-control I/O (`wlr-data-control` /
//! `ext-data-control-v1`), real-time compositor capability probing (`WaylandDataControlPolling`,
//! `WaylandCompositorRestricted`, or `Unavailable`), adaptive stationary-image polling throttle,
//! and `resume_baseline_epoch` post-pause resynchronization.

#[cfg(target_os = "linux")]
use std::io::{Read, Write};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::thread::{self, JoinHandle};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use cbx_model::{ClipboardEventHandler, ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_platform_shared::{
    CaptureGate, ClipboardBackend, ClipboardWatchSubscription, ForegroundWindowProbe,
    SelfWriteSuppressor,
};
#[cfg(target_os = "linux")]
use cbx_platform_shared::{
    ClipboardReadOutcome, MAX_CLIP_TEXT_BYTES, NativeChangeProcessor, NativeClipboardProbe,
    RawClipboardData, WaylandImagePollThrottle, classify_raw_clipboard_data,
    collect_wayland_probe_mimes, compute_wayland_formats_hash, compute_wayland_probe_fingerprint,
    encode_uri_list_paths, execute_suppressed_clear, execute_suppressed_write,
    is_linux_confidential_target_name, normalize_html_for_clipboard_write, parse_uri_list_paths,
    should_resync_wayland_baseline, sleep_interruptible,
};

#[cfg(target_os = "linux")]
const WL_CMD_TIMEOUT: Duration = Duration::from_millis(650);
#[cfg(target_os = "linux")]
const MAX_WL_IMAGE_BYTES: usize = 32 * 1024 * 1024;
#[cfg(target_os = "linux")]
const WAYLAND_POLL_INTERVAL_MS: u64 = 350;

/// Pure classifier mapping a `wl-paste --list-types` probe result into [`ClipboardWatchMode`].
///
/// Distinguishes an empty clipboard (`"Nothing is copied"`) from a compositor that denies
/// background `data-control` observation (e.g. stock GNOME without data-control support).
pub fn classify_wayland_watch_probe(
    has_wayland_display: bool,
    wl_paste_found: bool,
    exit_success: bool,
    stderr_text: &str,
) -> ClipboardWatchMode {
    if !has_wayland_display || !wl_paste_found {
        return ClipboardWatchMode::Unavailable;
    }
    if exit_success {
        return ClipboardWatchMode::WaylandDataControlPolling;
    }
    let low = stderr_text.to_ascii_lowercase();
    if low.contains("nothing is copied") || low.contains("no selection") {
        return ClipboardWatchMode::WaylandDataControlPolling;
    }
    if low.contains("does not support")
        || low.contains("not supported")
        || low.contains("data-control")
        || low.contains("data_control")
        || low.contains("zwlr_data_control")
        || low.contains("ext_data_control")
    {
        return ClipboardWatchMode::WaylandCompositorRestricted;
    }
    ClipboardWatchMode::Unavailable
}

/// Isolated Linux Wayland data-control clipboard backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxWaylandClipboardBackend;

impl LinuxWaylandClipboardBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "linux")]
struct BoundedOutput {
    success: bool,
    stdout: Vec<u8>,
    stderr: String,
}

#[cfg(target_os = "linux")]
fn run_wl_paste_bounded(args: &[&str], max_bytes: usize) -> Option<BoundedOutput> {
    let mut child = Command::new("wl-paste")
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
    }
    Some(BoundedOutput {
        success: status.success(),
        stdout,
        stderr,
    })
}

#[cfg(target_os = "linux")]
fn run_wl_copy_input(args: &[&str], payload_bytes: &[u8]) -> Result<(), PlatformError> {
    let mut child = Command::new("wl-copy")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| PlatformError::Clipboard(format!("spawn wl-copy failed: {err}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(payload_bytes).map_err(|err| {
            PlatformError::Clipboard(format!("write to wl-copy stdin failed: {err}"))
        })?;
    }

    let deadline = Instant::now() + WL_CMD_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                return Err(PlatformError::Clipboard(format!(
                    "wl-copy exited with status {status}"
                )));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                return Err(PlatformError::Clipboard(format!(
                    "wait wl-copy failed: {err}"
                )));
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn list_wayland_formats() -> Result<Vec<String>, ClipboardWatchMode> {
    let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_display {
        return Err(ClipboardWatchMode::Unavailable);
    }
    let Some(out) = run_wl_paste_bounded(&["--list-types"], 64 * 1024) else {
        return Err(ClipboardWatchMode::Unavailable);
    };
    if out.success {
        let formats = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        return Ok(formats);
    }
    let mode = classify_wayland_watch_probe(true, true, false, &out.stderr);
    if mode == ClipboardWatchMode::WaylandDataControlPolling {
        Ok(Vec::new())
    } else {
        Err(mode)
    }
}

#[cfg(target_os = "linux")]
fn read_mime_bytes(mime: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let out = run_wl_paste_bounded(&["--no-newline", "--type", mime], max_bytes)?;
    (out.success && !out.stdout.is_empty()).then_some(out.stdout)
}

#[cfg(target_os = "linux")]
fn probe_wayland_transaction(
    check_confidential: bool,
    source_app_name: Option<&str>,
    source_app_id: Option<&str>,
) -> NativeClipboardProbe {
    let Ok(formats) = list_wayland_formats() else {
        return NativeClipboardProbe::Busy("Wayland data-control unavailable".to_owned());
    };
    if formats.is_empty() {
        return NativeClipboardProbe::Ready {
            formats,
            native_formats: Vec::new(),
            os_confidential: false,
            outcome: ClipboardReadOutcome::Empty,
        };
    }
    if check_confidential && formats.iter().any(|f| is_linux_confidential_target_name(f)) {
        return NativeClipboardProbe::ConfidentialBlocked;
    }

    let files = if formats.iter().any(|f| f == "text/uri-list") {
        read_mime_bytes("text/uri-list", MAX_CLIP_TEXT_BYTES)
            .map(|b| parse_uri_list_paths(&String::from_utf8_lossy(&b)))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let plain_mime = formats
        .iter()
        .find(|f| f.eq_ignore_ascii_case("text/plain;charset=utf-8"))
        .map(String::as_str)
        .or_else(|| {
            formats
                .iter()
                .find(|f| f.eq_ignore_ascii_case("UTF8_STRING") || f.starts_with("text/plain"))
                .map(String::as_str)
        });
    let plain_text = plain_mime
        .and_then(|m| read_mime_bytes(m, MAX_CLIP_TEXT_BYTES))
        .map(|b| String::from_utf8_lossy(&b).into_owned());

    let html = formats
        .iter()
        .any(|f| f.eq_ignore_ascii_case("text/html"))
        .then(|| read_mime_bytes("text/html", MAX_CLIP_TEXT_BYTES))
        .flatten()
        .map(|b| String::from_utf8_lossy(&b).into_owned());

    let rtf = formats
        .iter()
        .find(|f| f.eq_ignore_ascii_case("text/rtf") || f.eq_ignore_ascii_case("application/rtf"))
        .and_then(|m| read_mime_bytes(m, MAX_CLIP_TEXT_BYTES))
        .map(|b| String::from_utf8_lossy(&b).into_owned());

    let native_png = formats
        .iter()
        .any(|f| f.eq_ignore_ascii_case("image/png"))
        .then(|| read_mime_bytes("image/png", MAX_WL_IMAGE_BYTES))
        .flatten();
    let has_image = native_png.is_some();

    let raw = RawClipboardData {
        formats: formats.clone(),
        files,
        atomic_text: None,
        plain_text,
        html,
        rtf,
        has_image,
        native_png,
        deferred_word_link_object: false,
        native_formats: Vec::new(),
    };
    let outcome =
        classify_raw_clipboard_data(raw, source_app_name, source_app_id, || None, || None);

    NativeClipboardProbe::Ready {
        formats,
        native_formats: Vec::new(),
        os_confidential: false,
        outcome,
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct WaylandProbeSnapshot {
    formats_hash: [u8; 32],
    light_fingerprint: Option<[u8; 32]>,
    image_fingerprint: Option<[u8; 32]>,
}

#[cfg(target_os = "linux")]
fn probe_wayland_snapshot(
    previous: Option<&WaylandProbeSnapshot>,
    throttle: &mut WaylandImagePollThrottle,
) -> Option<WaylandProbeSnapshot> {
    let formats = list_wayland_formats().ok()?;
    let formats_hash = compute_wayland_formats_hash(&formats)?;
    let probe_mimes = collect_wayland_probe_mimes(&formats);

    let mut light_buffers: Vec<(&'static str, Vec<u8>)> = Vec::with_capacity(probe_mimes.len());
    let mut has_image_png = false;

    for mime in probe_mimes {
        if mime == "image/png" {
            has_image_png = true;
            continue;
        }
        let actual_mime = if mime == "text/plain" {
            formats
                .iter()
                .find(|f| f.starts_with("text/plain"))
                .map(String::as_str)
                .unwrap_or("text/plain")
        } else {
            mime
        };
        if let Some(data) = read_mime_bytes(actual_mime, MAX_CLIP_TEXT_BYTES) {
            light_buffers.push((mime, data));
        }
    }

    let borrowed_light: Vec<(&str, &[u8])> = light_buffers
        .iter()
        .map(|(mime, data)| (*mime, data.as_slice()))
        .collect();
    let light_fingerprint = if borrowed_light.is_empty() {
        None
    } else {
        compute_wayland_probe_fingerprint(&formats, &borrowed_light)
    };

    let same_formats_and_light = previous.is_some_and(|prev| {
        prev.formats_hash == formats_hash && prev.light_fingerprint == light_fingerprint
    });

    let image_fingerprint = if !has_image_png {
        None
    } else if !same_formats_and_light {
        throttle.reset();
        read_mime_bytes("image/png", MAX_WL_IMAGE_BYTES)
            .and_then(|raw| compute_wayland_probe_fingerprint(&formats, &[("image/png", &raw)]))
    } else if !light_buffers.is_empty() {
        previous.and_then(|prev| prev.image_fingerprint)
    } else if throttle.should_probe_image_now() {
        let next_img_fp = read_mime_bytes("image/png", MAX_WL_IMAGE_BYTES)
            .and_then(|raw| compute_wayland_probe_fingerprint(&formats, &[("image/png", &raw)]));
        if previous.is_some_and(|prev| prev.image_fingerprint == next_img_fp) {
            throttle.record_image_unchanged();
        } else {
            throttle.reset();
        }
        next_img_fp
    } else {
        previous.and_then(|prev| prev.image_fingerprint)
    };

    Some(WaylandProbeSnapshot {
        formats_hash,
        light_fingerprint,
        image_fingerprint,
    })
}

#[cfg(target_os = "linux")]
struct WaylandPollingSubscription {
    stop_flag: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

#[cfg(target_os = "linux")]
impl ClipboardWatchSubscription for WaylandPollingSubscription {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Ok(mut slot) = self.worker.lock()
            && let Some(handle) = slot.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for WaylandPollingSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

impl ClipboardBackend for LinuxWaylandClipboardBackend {
    fn detect_watch_mode(&self) -> ClipboardWatchMode {
        #[cfg(target_os = "linux")]
        {
            match list_wayland_formats() {
                Ok(_) => ClipboardWatchMode::WaylandDataControlPolling,
                Err(mode) => mode,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            ClipboardWatchMode::Unavailable
        }
    }

    fn sequence_number(&self) -> Option<u64> {
        None
    }

    fn has_confidential_marker(&self) -> bool {
        false
    }

    fn native_png_format_name(&self) -> &'static str {
        "image/png"
    }

    fn check_native_png_format_before_read(&self) -> bool {
        false
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            match probe_wayland_transaction(false, None, None) {
                NativeClipboardProbe::Ready {
                    outcome: ClipboardReadOutcome::Captured(payload, _),
                    ..
                } => Ok(Some(payload)),
                NativeClipboardProbe::Ready { .. } | NativeClipboardProbe::ConfidentialBlocked => {
                    Ok(None)
                }
                NativeClipboardProbe::Busy(err) => Err(PlatformError::Clipboard(err)),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(PlatformError::Unsupported(
                "Linux Wayland clipboard backend is unavailable on non-Linux targets".to_owned(),
            ))
        }
    }

    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        suppressor: &SelfWriteSuppressor,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "linux")]
        {
            execute_suppressed_write(self, payload, suppressor, || match payload {
                ClipboardPayload::Text { plain } => {
                    run_wl_copy_input(&["--type", "text/plain;charset=utf-8"], plain.as_bytes())
                }
                ClipboardPayload::RichText { plain, html, rtf } => {
                    if let Some(h) = html {
                        let clean = normalize_html_for_clipboard_write(h);
                        if !clean.is_empty() {
                            return run_wl_copy_input(&["--type", "text/html"], clean.as_bytes());
                        }
                    }
                    if let Some(r) = rtf
                        && !r.is_empty()
                    {
                        return run_wl_copy_input(&["--type", "text/rtf"], r.as_bytes());
                    }
                    run_wl_copy_input(&["--type", "text/plain;charset=utf-8"], plain.as_bytes())
                }
                ClipboardPayload::Image { png_bytes, .. } => {
                    run_wl_copy_input(&["--type", "image/png"], png_bytes)
                }
                ClipboardPayload::Files { paths } => {
                    let uri_list = encode_uri_list_paths(paths);
                    run_wl_copy_input(&["--type", "text/uri-list"], uri_list.as_bytes())
                }
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (payload, suppressor);
            Err(PlatformError::Unsupported(
                "Linux Wayland clipboard backend is unavailable on non-Linux targets".to_owned(),
            ))
        }
    }

    fn clear(&self, suppressor: &SelfWriteSuppressor) -> Result<(), PlatformError> {
        #[cfg(target_os = "linux")]
        {
            execute_suppressed_clear(self, suppressor, || run_wl_copy_input(&["--clear"], &[]))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = suppressor;
            Err(PlatformError::Unsupported(
                "Linux Wayland clipboard backend is unavailable on non-Linux targets".to_owned(),
            ))
        }
    }

    fn start_watcher(
        &self,
        gate: CaptureGate,
        suppressor: SelfWriteSuppressor,
        foreground_probe: ForegroundWindowProbe,
        on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            match self.detect_watch_mode() {
                ClipboardWatchMode::WaylandCompositorRestricted => {
                    return Err(PlatformError::Unsupported(
                        "Wayland compositor does not support background data-control clipboard monitoring"
                            .to_owned(),
                    ));
                }
                ClipboardWatchMode::Unavailable => {
                    return Err(PlatformError::Unsupported(
                        "Wayland clipboard watcher requires WAYLAND_DISPLAY and wl-clipboard (`wl-paste`)"
                            .to_owned(),
                    ));
                }
                ClipboardWatchMode::EventDriven | ClipboardWatchMode::WaylandDataControlPolling => {
                }
            }

            let processor = NativeChangeProcessor::new(
                Arc::new(*self),
                gate,
                suppressor,
                foreground_probe,
                on_event,
            );
            let stop_flag = Arc::new(AtomicBool::new(false));
            let stop_worker = Arc::clone(&stop_flag);

            let handle = thread::Builder::new()
                .name("cbx-wayland-clipboard-watcher".to_owned())
                .spawn(move || {
                    let mut throttle = WaylandImagePollThrottle::default();
                    let mut was_paused = processor.gate.is_paused();
                    let mut seen_resume_epoch = processor.gate.resume_baseline_epoch();
                    let mut last_snapshot = if was_paused {
                        None
                    } else {
                        probe_wayland_snapshot(None, &mut throttle)
                    };

                    while !stop_worker.load(Ordering::Acquire) {
                        if !sleep_interruptible(&stop_worker, WAYLAND_POLL_INTERVAL_MS) {
                            return;
                        }
                        if processor.gate.is_paused() {
                            was_paused = true;
                            continue;
                        }
                        let current_epoch = processor.gate.resume_baseline_epoch();
                        if should_resync_wayland_baseline(
                            was_paused,
                            seen_resume_epoch,
                            current_epoch,
                        ) {
                            throttle.reset();
                            last_snapshot = probe_wayland_snapshot(None, &mut throttle);
                            was_paused = false;
                            seen_resume_epoch = current_epoch;
                            continue;
                        }

                        let next_snapshot =
                            probe_wayland_snapshot(last_snapshot.as_ref(), &mut throttle);
                        if next_snapshot != last_snapshot {
                            let has_content = next_snapshot.is_some();
                            last_snapshot = next_snapshot;
                            throttle.reset();
                            if has_content {
                                processor.process_change(0, probe_wayland_transaction);
                            }
                        }
                    }
                })
                .map_err(|err| {
                    PlatformError::Clipboard(format!("spawn Wayland watcher thread failed: {err}"))
                })?;

            Ok(Box::new(WaylandPollingSubscription {
                stop_flag,
                worker: Mutex::new(Some(handle)),
            }))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (gate, suppressor, foreground_probe, on_event);
            Err(PlatformError::Unsupported(
                "Linux Wayland clipboard watcher is unavailable on non-Linux targets".to_owned(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::AppConfig;
    use cbx_platform_shared::{
        LINUX_CONFIDENTIAL_TARGET_NAMES, WaylandImagePollThrottle, should_resync_wayland_baseline,
    };

    use super::*;

    #[test]
    fn wayland_watch_probe_classifier_distinguishes_empty_clipboard_from_restricted_compositor() {
        assert_eq!(
            classify_wayland_watch_probe(false, true, true, ""),
            ClipboardWatchMode::Unavailable
        );
        assert_eq!(
            classify_wayland_watch_probe(true, false, false, ""),
            ClipboardWatchMode::Unavailable
        );
        assert_eq!(
            classify_wayland_watch_probe(true, true, true, ""),
            ClipboardWatchMode::WaylandDataControlPolling
        );
        assert_eq!(
            classify_wayland_watch_probe(true, true, false, "Nothing is copied\n"),
            ClipboardWatchMode::WaylandDataControlPolling
        );
        assert_eq!(
            classify_wayland_watch_probe(
                true,
                true,
                false,
                "Compositor does not support wlr-data-control-unstable-v1\n"
            ),
            ClipboardWatchMode::WaylandCompositorRestricted
        );
    }

    #[test]
    fn wayland_clipboard_contract_throttle_and_baseline_resync_match_spec() {
        let backend = LinuxWaylandClipboardBackend::new();
        assert_eq!(backend.sequence_number(), None);
        assert!(!backend.has_confidential_marker());
        assert_eq!(backend.native_png_format_name(), "image/png");
        assert!(!backend.check_native_png_format_before_read());
        assert!(!backend.prefer_windows_multi_format_png_write());

        let mut throttle = WaylandImagePollThrottle::default();
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert!(!throttle.should_probe_image_now());

        let gate = CaptureGate::from_config(&AppConfig::default());
        let epoch_before = gate.resume_baseline_epoch();
        gate.pause_indefinitely();
        gate.resume();
        let epoch_after = gate.resume_baseline_epoch();
        assert!(should_resync_wayland_baseline(
            false,
            epoch_before,
            epoch_after
        ));

        let secret_formats = vec![
            "text/plain;charset=utf-8".to_owned(),
            LINUX_CONFIDENTIAL_TARGET_NAMES[0].to_owned(),
        ];
        // Out-of-the-box default configuration performs zero content filtering.
        assert!(!gate.should_skip_capture_with_os_marker(
            None,
            None,
            None,
            &secret_formats,
            backend.has_confidential_marker(),
        ));

        let opted_in_gate = CaptureGate::from_config(&AppConfig {
            ignore_confidential_clipboard: true,
            ..AppConfig::default()
        });
        assert!(opted_in_gate.should_skip_capture_with_os_marker(
            None,
            None,
            None,
            &secret_formats,
            backend.has_confidential_marker(),
        ));
    }
}
