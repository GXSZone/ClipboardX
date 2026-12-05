#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

//! Linux X11: event-driven clipboard watching, multi-format codec, change-sequence tracking,
//! self-capture suppression, and `x-kde-passwordManagerHint` privacy filtering isolated from Wayland.

pub mod privacy;
#[cfg(target_os = "linux")]
mod x11_probe;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict,
};

#[cfg(target_os = "linux")]
const SELF_WRITE_SUPPRESSION_MS: u64 = 250;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[derive(Debug, Default)]
struct SequenceState {
    seq: AtomicU64,
    #[cfg(any(target_os = "linux", test))]
    last_owner: AtomicU64,
    last_self_write_ms: AtomicU64,
}

impl SequenceState {
    fn bump(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::AcqRel).saturating_add(1)
    }

    fn mark_self_write(&self) {
        self.last_self_write_ms
            .store(now_epoch_ms(), Ordering::Release);
        let _ = self.bump();
    }

    #[cfg(target_os = "linux")]
    fn is_within_self_write_window(&self) -> bool {
        let last = self.last_self_write_ms.load(Ordering::Acquire);
        last != 0 && now_epoch_ms().saturating_sub(last) <= SELF_WRITE_SUPPRESSION_MS
    }

    #[cfg(any(target_os = "linux", test))]
    fn observe_owner(&self, owner: u64) -> u64 {
        let prev = self.last_owner.swap(owner, Ordering::AcqRel);
        if prev != owner && owner != 0 {
            self.bump()
        } else {
            self.seq.load(Ordering::Acquire)
        }
    }
}

/// Linux X11 clipboard backend.
#[derive(Debug, Default)]
pub struct LinuxX11ClipboardBackend {
    state: Arc<SequenceState>,
}

impl LinuxX11ClipboardBackend {
    pub fn new() -> Self {
        Self {
            state: Arc::new(SequenceState::default()),
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::{SystemTime, UNIX_EPOCH};

    use cbx_model::{CapturedClipboardEvent, ClipboardPayload, ClipboardWatchMode, PlatformError};
    use cbx_plat_clipboard::{ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict};
    use clipboard_rs::common::RustImage;
    use clipboard_rs::{
        Clipboard, ClipboardContent, ClipboardContext, ClipboardHandler, ClipboardWatcher,
        ClipboardWatcherContext, ContentFormat, RustImageData,
    };

    use crate::privacy::{
        dimensions_within_decode_budget, evaluate_target_names, read_png_ihdr_dimensions,
    };
    use crate::{SequenceState, x11_probe};

    pub fn watch_mode() -> ClipboardWatchMode {
        if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
            ClipboardWatchMode::EventDriven
        } else {
            ClipboardWatchMode::Unavailable
        }
    }

    pub fn sequence_number(state: &SequenceState) -> Option<u64> {
        let owner = x11_probe::query_clipboard_owner_xid()?;
        let seq = state.observe_owner(owner);
        (seq != 0).then_some(seq)
    }

    pub fn probe_privacy() -> PrivacyProbeVerdict {
        if x11_probe::probe_clipboard_confidential_targets() {
            return PrivacyProbeVerdict::SkipConfidential;
        }
        if let Ok(ctx) = ClipboardContext::new()
            && let Ok(formats) = ctx.available_formats()
        {
            return evaluate_target_names(&formats);
        }
        PrivacyProbeVerdict::AllowCapture
    }

    pub fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
        let ctx = ClipboardContext::new()
            .map_err(|err| PlatformError::Clipboard(format!("open X11 clipboard failed: {err}")))?;

        if ctx.has(ContentFormat::Files)
            && let Ok(files) = ctx.get_files()
            && !files.is_empty()
        {
            return Ok(Some(ClipboardPayload::Files { paths: files }));
        }

        if ctx.has(ContentFormat::Image) {
            if let Ok(raw_png) = ctx.get_buffer("image/png")
                && let Some((w, h)) = read_png_ihdr_dimensions(&raw_png)
            {
                if !dimensions_within_decode_budget(w, h) {
                    tracing::warn!(w, h, "skipping oversized X11 PNG clipboard payload");
                    return Ok(None);
                }
                return Ok(Some(ClipboardPayload::Image {
                    png_bytes: raw_png,
                    width: w,
                    height: h,
                }));
            }
            if let Ok(img) = ctx.get_image() {
                let (w, h) = img.get_size();
                if dimensions_within_decode_budget(w, h)
                    && let Ok(png) = img.to_png()
                {
                    return Ok(Some(ClipboardPayload::Image {
                        png_bytes: png.get_bytes().to_vec(),
                        width: w,
                        height: h,
                    }));
                }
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
        state: &SequenceState,
    ) -> Result<(), PlatformError> {
        let ctx = ClipboardContext::new()
            .map_err(|err| PlatformError::Clipboard(format!("open X11 clipboard failed: {err}")))?;

        match payload {
            ClipboardPayload::Text { plain } => {
                if mark_confidential {
                    let contents = vec![
                        ClipboardContent::Text(plain.clone()),
                        ClipboardContent::Other(
                            "x-kde-passwordManagerHint".to_owned(),
                            b"secret".to_vec(),
                        ),
                    ];
                    if ctx.set(contents).is_err() {
                        ctx.set_text(plain.clone())
                            .map_err(|err| PlatformError::Clipboard(err.to_string()))?;
                    }
                } else {
                    ctx.set_text(plain.clone())
                        .map_err(|err| PlatformError::Clipboard(err.to_string()))?;
                }
            }
            ClipboardPayload::RichText { plain, html, rtf } => {
                let mut contents = vec![ClipboardContent::Text(plain.clone())];
                if let Some(h) = html {
                    contents.push(ClipboardContent::Html(h.clone()));
                }
                if let Some(r) = rtf {
                    contents.push(ClipboardContent::Rtf(r.clone()));
                }
                if mark_confidential {
                    contents.push(ClipboardContent::Other(
                        "x-kde-passwordManagerHint".to_owned(),
                        b"secret".to_vec(),
                    ));
                }
                if ctx.set(contents).is_err() {
                    if let Some(h) = html {
                        let _ = ctx.set_html(h.clone());
                    } else if let Some(r) = rtf {
                        let _ = ctx.set_rich_text(r.clone());
                    } else {
                        ctx.set_text(plain.clone())
                            .map_err(|err| PlatformError::Clipboard(err.to_string()))?;
                    }
                }
            }
            ClipboardPayload::Image { png_bytes, .. } => {
                let img = RustImageData::from_bytes(png_bytes)
                    .map_err(|err| PlatformError::Clipboard(format!("decode png failed: {err}")))?;
                ctx.set_image(img)
                    .map_err(|err| PlatformError::Clipboard(err.to_string()))?;
            }
            ClipboardPayload::Files { paths } => {
                ctx.set_files(paths.clone())
                    .map_err(|err| PlatformError::Clipboard(err.to_string()))?;
            }
        }

        state.mark_self_write();
        if let Some(owner) = x11_probe::query_clipboard_owner_xid() {
            state.last_owner.store(owner, Ordering::Release);
        }
        Ok(())
    }

    pub fn clear(state: &SequenceState) -> Result<(), PlatformError> {
        let ctx = ClipboardContext::new()
            .map_err(|err| PlatformError::Clipboard(format!("open X11 clipboard failed: {err}")))?;
        ctx.clear()
            .map_err(|err| PlatformError::Clipboard(err.to_string()))?;
        state.mark_self_write();
        Ok(())
    }

    struct X11WatchHandler {
        callback: ClipboardEventCallback,
        state: Arc<SequenceState>,
    }

    impl ClipboardHandler for X11WatchHandler {
        fn on_clipboard_change(&mut self) {
            let _ = self.state.bump();
            if self.state.is_within_self_write_window() {
                return;
            }
            if probe_privacy() != PrivacyProbeVerdict::AllowCapture {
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
        state: Arc<SequenceState>,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        let mut watcher = ClipboardWatcherContext::new().map_err(|err| {
            PlatformError::Clipboard(format!("init X11 clipboard watcher failed: {err}"))
        })?;
        let shutdown = watcher.get_shutdown_channel();
        watcher.add_handler(X11WatchHandler { callback, state });
        let _ = std::thread::Builder::new()
            .name("cbx-linux-x11-clip-watch".to_owned())
            .spawn(move || {
                watcher.start_watch();
            });
        Ok(ClipboardWatchHandle::new(move || {
            shutdown.stop();
        }))
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::sync::Arc;

    use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
    use cbx_plat_clipboard::{ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict};

    use crate::SequenceState;

    pub fn watch_mode() -> ClipboardWatchMode {
        ClipboardWatchMode::EventDriven
    }
    pub fn sequence_number(_state: &SequenceState) -> Option<u64> {
        None
    }
    pub fn probe_privacy() -> PrivacyProbeVerdict {
        PrivacyProbeVerdict::AllowCapture
    }
    pub fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
        Ok(None)
    }
    pub fn write_payload(
        _payload: &ClipboardPayload,
        _mark_confidential: bool,
        state: &SequenceState,
    ) -> Result<(), PlatformError> {
        state.mark_self_write();
        Err(PlatformError::Unsupported("not Linux X11".to_owned()))
    }
    pub fn clear(state: &SequenceState) -> Result<(), PlatformError> {
        state.mark_self_write();
        Ok(())
    }
    pub fn start_watcher(
        _callback: ClipboardEventCallback,
        _state: Arc<SequenceState>,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        Ok(ClipboardWatchHandle::noop())
    }
}

impl ClipboardBackend for LinuxX11ClipboardBackend {
    fn watch_mode(&self) -> ClipboardWatchMode {
        imp::watch_mode()
    }

    fn sequence_number(&self) -> Option<u64> {
        imp::sequence_number(&self.state)
    }

    fn probe_privacy(&self) -> PrivacyProbeVerdict {
        imp::probe_privacy()
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        imp::read_snapshot()
    }

    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        mark_confidential: bool,
    ) -> Result<(), PlatformError> {
        imp::write_payload(payload, mark_confidential, &self.state)
    }

    fn clear(&self) -> Result<(), PlatformError> {
        imp::clear(&self.state)
    }

    fn start_watcher(
        &self,
        callback: ClipboardEventCallback,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        imp::start_watcher(callback, Arc::clone(&self.state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::privacy::{
        LINUX_CONFIDENTIAL_TARGET_NAMES, dimensions_within_decode_budget, evaluate_target_names,
        is_linux_confidential_target_name, read_png_ihdr_dimensions,
    };

    #[test]
    fn privacy_probe_recognizes_kde_and_password_manager_mime_hints() {
        for mime in LINUX_CONFIDENTIAL_TARGET_NAMES {
            assert!(is_linux_confidential_target_name(mime));
        }
        assert!(is_linux_confidential_target_name(
            "X-KDE-PASSWORDMANAGERHINT"
        ));
        assert!(!is_linux_confidential_target_name("UTF8_STRING"));

        assert_eq!(
            evaluate_target_names(&["UTF8_STRING", "x-kde-passwordManagerHint"]),
            PrivacyProbeVerdict::SkipConfidential
        );
        assert_eq!(
            evaluate_target_names(&["UTF8_STRING", "text/plain;charset=utf-8"]),
            PrivacyProbeVerdict::AllowCapture
        );
    }

    #[test]
    fn png_ihdr_header_validation_enforces_decode_budget() {
        let mut fake_png = Vec::new();
        fake_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        fake_png.extend_from_slice(&13u32.to_be_bytes());
        fake_png.extend_from_slice(b"IHDR");
        fake_png.extend_from_slice(&1920u32.to_be_bytes());
        fake_png.extend_from_slice(&1080u32.to_be_bytes());
        assert_eq!(read_png_ihdr_dimensions(&fake_png), Some((1920, 1080)));
        assert!(dimensions_within_decode_budget(1920, 1080));
        assert!(!dimensions_within_decode_budget(15_000, 2000));
        assert!(!dimensions_within_decode_budget(6000, 6000));

        let seq_state = SequenceState::default();
        assert_eq!(seq_state.observe_owner(0), 0);
        assert_eq!(seq_state.observe_owner(100), 1);
        assert_eq!(seq_state.observe_owner(100), 1);
        assert_eq!(seq_state.observe_owner(200), 2);
    }
}
