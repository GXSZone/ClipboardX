#![allow(unsafe_code)]

//! Windows: event-driven clipboard watching, multi-format codec,
//! self-capture sequence suppression, and native Win32 confidentiality marker probing.

mod privacy;

pub use privacy::attach_windows_confidential_marker;

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict,
};

/// Windows clipboard & privacy probe backend.
#[derive(Debug, Default)]
pub struct WinClipboardBackend {
    last_self_write_seq: Arc<AtomicU64>,
}

impl WinClipboardBackend {
    pub fn new() -> Self {
        Self {
            last_self_write_seq: Arc::new(AtomicU64::new(0)),
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use cbx_model::{CapturedClipboardEvent, ClipboardPayload, PlatformError};
    use cbx_plat_clipboard::{ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict};
    use clipboard_rs::common::RustImage;
    use clipboard_rs::{
        Clipboard, ClipboardContent, ClipboardContext, ClipboardHandler, ClipboardWatcher,
        ClipboardWatcherContext, ContentFormat, RustImageData,
    };
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

    use crate::privacy;

    const MAX_IMAGE_EDGE: u32 = 12_000;
    const MAX_IMAGE_PIXELS: u64 = 25_000_000;
    const OPEN_RETRY_DELAYS_MS: [u64; 3] = [15, 35, 75];

    fn retry_clipboard_op<T>(
        mut op: impl FnMut() -> Result<T, PlatformError>,
    ) -> Result<T, PlatformError> {
        let mut last_err = match op() {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        for delay_ms in OPEN_RETRY_DELAYS_MS {
            std::thread::sleep(Duration::from_millis(delay_ms));
            match op() {
                Ok(v) => return Ok(v),
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    fn dimensions_within_decode_budget(w: u32, h: u32) -> bool {
        w > 0
            && h > 0
            && w <= MAX_IMAGE_EDGE
            && h <= MAX_IMAGE_EDGE
            && u64::from(w).saturating_mul(u64::from(h)) <= MAX_IMAGE_PIXELS
    }

    fn read_png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
        const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        if bytes.len() < 24 || bytes[..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
            return None;
        }
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (w > 0 && h > 0).then_some((w, h))
    }

    pub fn sequence_number() -> Option<u64> {
        // SAFETY: `GetClipboardSequenceNumber` is a thread-safe lock-free Win32 query.
        let seq = unsafe { GetClipboardSequenceNumber() };
        (seq != 0).then_some(u64::from(seq))
    }

    fn read_snapshot_once() -> Result<Option<ClipboardPayload>, PlatformError> {
        let ctx = ClipboardContext::new()
            .map_err(|e| PlatformError::Clipboard(format!("open clipboard context failed: {e}")))?;
        if ctx.has(ContentFormat::Files)
            && let Ok(files) = ctx.get_files()
            && !files.is_empty()
        {
            return Ok(Some(ClipboardPayload::Files { paths: files }));
        }
        // Fast zero-decode PNG passthrough + 25MP/12,000px bomb guard.
        if let Ok(raw_png) = ctx.get_buffer("PNG")
            && let Some((w, h)) = read_png_ihdr_dimensions(&raw_png)
        {
            if !dimensions_within_decode_budget(w, h) {
                return Ok(None);
            }
            return Ok(Some(ClipboardPayload::Image {
                png_bytes: raw_png,
                width: w,
                height: h,
            }));
        }
        if ctx.has(ContentFormat::Image)
            && let Ok(img) = ctx.get_image()
        {
            let (w, h) = img.get_size();
            if !dimensions_within_decode_budget(w, h) {
                return Ok(None);
            }
            if let Ok(png) = img.to_png() {
                return Ok(Some(ClipboardPayload::Image {
                    png_bytes: png.get_bytes().to_vec(),
                    width: w,
                    height: h,
                }));
            }
        }
        let html = ctx
            .has(ContentFormat::Html)
            .then(|| ctx.get_html().ok())
            .flatten();
        let rtf = ctx
            .has(ContentFormat::Rtf)
            .then(|| ctx.get_rich_text().ok())
            .flatten();
        if let Ok(plain) = ctx.get_text() {
            if html.is_some() || rtf.is_some() {
                return Ok(Some(ClipboardPayload::RichText { plain, html, rtf }));
            }
            if !plain.is_empty() {
                return Ok(Some(ClipboardPayload::Text { plain }));
            }
        }
        Ok(None)
    }

    pub fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
        retry_clipboard_op(read_snapshot_once)
    }

    fn write_payload_once(
        payload: &ClipboardPayload,
        mark_confidential: bool,
        self_seq: &AtomicU64,
    ) -> Result<(), PlatformError> {
        let ctx = ClipboardContext::new()
            .map_err(|e| PlatformError::Clipboard(format!("open clipboard context failed: {e}")))?;
        match payload {
            ClipboardPayload::Text { plain } => ctx
                .set_text(plain.clone())
                .map_err(|e| PlatformError::Clipboard(e.to_string()))?,
            ClipboardPayload::RichText { plain, html, rtf } => {
                // Always write plain-text fallback alongside HTML/RTF so plain editors & IDEs work.
                let mut contents = Vec::with_capacity(3);
                if !plain.is_empty() {
                    contents.push(ClipboardContent::Text(plain.clone()));
                }
                if let Some(h) = html {
                    contents.push(ClipboardContent::Html(h.clone()));
                }
                if let Some(r) = rtf {
                    contents.push(ClipboardContent::Rtf(r.clone()));
                }
                if contents.is_empty() {
                    ctx.set_text(plain.clone())
                        .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
                } else {
                    ctx.set(contents)
                        .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
                }
            }
            ClipboardPayload::Image { png_bytes, .. } => {
                let img = RustImageData::from_bytes(png_bytes)
                    .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
                // Write both DIB (for legacy apps) and raw PNG (preserving alpha for IM/Office).
                ctx.set(vec![
                    ClipboardContent::Image(img),
                    ClipboardContent::Other("PNG".to_owned(), png_bytes.clone()),
                ])
                .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
            }
            ClipboardPayload::Files { paths } => ctx
                .set_files(paths.clone())
                .map_err(|e| PlatformError::Clipboard(e.to_string()))?,
        }
        if mark_confidential {
            privacy::attach_windows_confidential_marker();
        }
        if let Some(seq) = sequence_number() {
            self_seq.store(seq, Ordering::Release);
        }
        Ok(())
    }

    pub fn write_payload(
        payload: &ClipboardPayload,
        mark_confidential: bool,
        self_seq: &AtomicU64,
    ) -> Result<(), PlatformError> {
        retry_clipboard_op(|| write_payload_once(payload, mark_confidential, self_seq))
    }

    pub fn clear(self_seq: &AtomicU64) -> Result<(), PlatformError> {
        retry_clipboard_op(|| {
            let ctx =
                ClipboardContext::new().map_err(|e| PlatformError::Clipboard(e.to_string()))?;
            ctx.clear()
                .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
            if let Some(seq) = sequence_number() {
                self_seq.store(seq, Ordering::Release);
            }
            Ok(())
        })
    }

    struct WinWatchHandler {
        callback: Arc<dyn Fn(CapturedClipboardEvent) + Send + Sync>,
        self_seq: Arc<AtomicU64>,
    }

    impl ClipboardHandler for WinWatchHandler {
        fn on_clipboard_change(&mut self) {
            if let Some(seq) = sequence_number()
                && seq == self.self_seq.load(Ordering::Acquire)
            {
                return;
            }
            if privacy::probe_privacy() != PrivacyProbeVerdict::AllowCapture {
                return;
            }
            if let Ok(Some(payload)) = read_snapshot() {
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                (self.callback)(CapturedClipboardEvent {
                    payload,
                    source_app_name: None,
                    source_app_id: None,
                    captured_at_ms: now_ms,
                });
            }
        }
    }

    pub fn start_watcher(
        callback: ClipboardEventCallback,
        self_seq: Arc<AtomicU64>,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        let callback: Arc<dyn Fn(CapturedClipboardEvent) + Send + Sync> = Arc::from(callback);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop_flag);
        let initial_watcher = ClipboardWatcherContext::new()
            .map_err(|e| PlatformError::Clipboard(format!("init clipboard watcher failed: {e}")))?;
        let shutdown_slot = Arc::new(std::sync::Mutex::new(Some(
            initial_watcher.get_shutdown_channel(),
        )));
        let shutdown_thread = Arc::clone(&shutdown_slot);

        let _ = std::thread::Builder::new()
            .name("cbx-win-clipboard-watch".to_owned())
            .spawn(move || {
                let mut current = Some(initial_watcher);
                while !stop_thread.load(Ordering::Acquire) {
                    let mut watcher = match current.take() {
                        Some(w) => w,
                        None => match ClipboardWatcherContext::new() {
                            Ok(w) => {
                                if let Ok(mut guard) = shutdown_thread.lock() {
                                    *guard = Some(w.get_shutdown_channel());
                                }
                                w
                            }
                            Err(_) => {
                                std::thread::sleep(Duration::from_millis(500));
                                continue;
                            }
                        },
                    };
                    watcher.add_handler(WinWatchHandler {
                        callback: Arc::clone(&callback),
                        self_seq: Arc::clone(&self_seq),
                    });
                    watcher.start_watch();
                    if !stop_thread.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
            });
        Ok(ClipboardWatchHandle::new(move || {
            stop_flag.store(true, Ordering::Release);
            if let Ok(mut guard) = shutdown_slot.lock()
                && let Some(ch) = guard.take()
            {
                ch.stop();
            }
        }))
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;

    use cbx_model::{ClipboardPayload, PlatformError};
    use cbx_plat_clipboard::{ClipboardEventCallback, ClipboardWatchHandle};

    pub fn sequence_number() -> Option<u64> {
        None
    }
    pub fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
        Ok(None)
    }
    pub fn write_payload(
        _: &ClipboardPayload,
        _: bool,
        _: &AtomicU64,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Windows".to_owned()))
    }
    pub fn clear(_: &AtomicU64) -> Result<(), PlatformError> {
        Ok(())
    }
    pub fn start_watcher(
        _: ClipboardEventCallback,
        _: Arc<AtomicU64>,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        Ok(ClipboardWatchHandle::noop())
    }
}

impl ClipboardBackend for WinClipboardBackend {
    fn watch_mode(&self) -> ClipboardWatchMode {
        ClipboardWatchMode::EventDriven
    }

    fn sequence_number(&self) -> Option<u64> {
        imp::sequence_number()
    }

    fn probe_privacy(&self) -> PrivacyProbeVerdict {
        privacy::probe_privacy()
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        imp::read_snapshot()
    }

    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        mark_confidential: bool,
    ) -> Result<(), PlatformError> {
        imp::write_payload(
            payload,
            mark_confidential,
            self.last_self_write_seq.as_ref(),
        )
    }

    fn clear(&self) -> Result<(), PlatformError> {
        imp::clear(self.last_self_write_seq.as_ref())
    }

    fn start_watcher(
        &self,
        callback: ClipboardEventCallback,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        imp::start_watcher(callback, Arc::clone(&self.last_self_write_seq))
    }
}
