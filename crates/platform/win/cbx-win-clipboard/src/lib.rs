#![allow(unsafe_code)]

//! Windows: event-driven clipboard watching, multi-format codec,
//! self-capture sequence suppression, and native Win32 confidentiality marker probing.

mod privacy;

pub use privacy::attach_windows_confidential_marker;

use std::sync::atomic::{AtomicU64, Ordering};

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict,
};

/// Windows clipboard & privacy probe backend.
#[derive(Debug, Default)]
pub struct WinClipboardBackend {
    last_self_write_seq: AtomicU64,
}

impl WinClipboardBackend {
    pub const fn new() -> Self {
        Self {
            last_self_write_seq: AtomicU64::new(0),
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use cbx_model::{CapturedClipboardEvent, ClipboardPayload, PlatformError};
    use cbx_plat_clipboard::{ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict};
    use clipboard_rs::common::RustImage;
    use clipboard_rs::{
        Clipboard, ClipboardContext, ClipboardHandler, ClipboardWatcher, ClipboardWatcherContext,
        ContentFormat, RustImageData,
    };
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

    use crate::privacy;

    pub fn sequence_number() -> Option<u64> {
        // SAFETY: `GetClipboardSequenceNumber` is a thread-safe lock-free Win32 query.
        let seq = unsafe { GetClipboardSequenceNumber() };
        (seq != 0).then_some(u64::from(seq))
    }

    pub fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
        let ctx = ClipboardContext::new()
            .map_err(|e| PlatformError::Clipboard(format!("open clipboard context failed: {e}")))?;
        if ctx.has(ContentFormat::Files)
            && let Ok(files) = ctx.get_files()
            && !files.is_empty()
        {
            return Ok(Some(ClipboardPayload::Files { paths: files }));
        }
        if ctx.has(ContentFormat::Image)
            && let Ok(img) = ctx.get_image()
        {
            let (w, h) = img.get_size();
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

    pub fn write_payload(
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
                if let Some(h) = html {
                    let _ = ctx.set_html(h.clone());
                } else if let Some(r) = rtf {
                    let _ = ctx.set_rich_text(r.clone());
                } else {
                    ctx.set_text(plain.clone())
                        .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
                }
            }
            ClipboardPayload::Image { png_bytes, .. } => {
                let img = RustImageData::from_bytes(png_bytes)
                    .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
                ctx.set_image(img)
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

    pub fn clear(self_seq: &AtomicU64) -> Result<(), PlatformError> {
        let ctx = ClipboardContext::new().map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        ctx.clear()
            .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        if let Some(seq) = sequence_number() {
            self_seq.store(seq, Ordering::Release);
        }
        Ok(())
    }

    struct WinWatchHandler {
        callback: ClipboardEventCallback,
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
        self_seq_value: u64,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        let mut watcher = ClipboardWatcherContext::new()
            .map_err(|e| PlatformError::Clipboard(format!("init clipboard watcher failed: {e}")))?;
        let shutdown = watcher.get_shutdown_channel();
        let handler = WinWatchHandler {
            callback,
            self_seq: Arc::new(AtomicU64::new(self_seq_value)),
        };
        watcher.add_handler(handler);
        let _ = std::thread::Builder::new()
            .name("cbx-win-clipboard-watch".to_owned())
            .spawn(move || {
                watcher.start_watch();
            });
        Ok(ClipboardWatchHandle::new(move || {
            shutdown.stop();
        }))
    }
}

#[cfg(not(windows))]
mod imp {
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
        _: u64,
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
        imp::write_payload(payload, mark_confidential, &self.last_self_write_seq)
    }

    fn clear(&self) -> Result<(), PlatformError> {
        imp::clear(&self.last_self_write_seq)
    }

    fn start_watcher(
        &self,
        callback: ClipboardEventCallback,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        imp::start_watcher(callback, self.last_self_write_seq.load(Ordering::Acquire))
    }
}
