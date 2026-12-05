#![forbid(unsafe_code)]

//! Linux Wayland: `ext-data-control` / `wlr-data-control` clipboard backend with
//! `wl-paste` / `wl-copy` graceful fallback, privacy MIME detection (`x-kde-passwordManagerHint`),
//! self-capture suppression, and sampled adaptive-backoff image monitoring (isolated from X11).

pub mod privacy;
pub mod wl_cli;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict,
};

#[cfg(target_os = "linux")]
const SELF_WRITE_SUPPRESSION_MS: u64 = 450;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[derive(Debug, Default)]
struct WaylandSeqState {
    seq: AtomicU64,
    last_self_write_ms: AtomicU64,
}

impl WaylandSeqState {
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
}

/// Linux Wayland clipboard backend.
#[derive(Debug, Default)]
pub struct LinuxWaylandClipboardBackend {
    state: Arc<WaylandSeqState>,
}

impl LinuxWaylandClipboardBackend {
    pub fn new() -> Self {
        Self {
            state: Arc::new(WaylandSeqState::default()),
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use cbx_model::{CapturedClipboardEvent, ClipboardPayload, ClipboardWatchMode, PlatformError};
    use cbx_plat_clipboard::{ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict};
    use clipboard_rs::common::RustImage;
    use clipboard_rs::{
        Clipboard, ClipboardContent, ClipboardContext, ContentFormat, RustImageData,
    };

    use crate::WaylandSeqState;
    use crate::privacy::{
        WaylandImagePollThrottle, collect_probe_mimes, compute_formats_hash,
        compute_probe_fingerprint, dimensions_within_decode_budget, evaluate_wayland_mime_types,
        read_png_ihdr_dimensions,
    };
    use crate::wl_cli;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct WaylandProbeSnapshot {
        formats_hash: [u8; 32],
        light_fingerprint: Option<[u8; 32]>,
        image_fingerprint: Option<[u8; 32]>,
    }

    pub fn watch_mode() -> ClipboardWatchMode {
        if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty()) {
            return ClipboardWatchMode::Unavailable;
        }
        if ClipboardContext::new().is_ok() {
            ClipboardWatchMode::WaylandDataControlEventStream
        } else {
            ClipboardWatchMode::WaylandAdaptiveBackoff
        }
    }

    pub fn probe_privacy() -> PrivacyProbeVerdict {
        if let Ok(ctx) = ClipboardContext::new()
            && let Ok(formats) = ctx.available_formats()
        {
            return evaluate_wayland_mime_types(&formats);
        }
        if let Some(types) = wl_cli::cli::list_types() {
            return evaluate_wayland_mime_types(&types);
        }
        PrivacyProbeVerdict::AllowCapture
    }

    pub fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
        if let Ok(ctx) = ClipboardContext::new() {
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
                        tracing::warn!(w, h, "skipping oversized Wayland PNG clipboard payload");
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
            return Ok(None);
        }

        wl_cli::cli::read_snapshot()
    }

    pub fn write_payload(
        payload: &ClipboardPayload,
        mark_confidential: bool,
        state: &WaylandSeqState,
    ) -> Result<(), PlatformError> {
        if let Ok(ctx) = ClipboardContext::new() {
            let write_res = match payload {
                ClipboardPayload::Text { plain } => {
                    if mark_confidential {
                        let contents = vec![
                            ClipboardContent::Text(plain.clone()),
                            ClipboardContent::Other(
                                "x-kde-passwordManagerHint".to_owned(),
                                b"secret".to_vec(),
                            ),
                        ];
                        ctx.set(contents).or_else(|_| ctx.set_text(plain.clone()))
                    } else {
                        ctx.set_text(plain.clone())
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
                    ctx.set(contents).or_else(|_| ctx.set_text(plain.clone()))
                }
                ClipboardPayload::Image { png_bytes, .. } => {
                    RustImageData::from_bytes(png_bytes).and_then(|img| ctx.set_image(img))
                }
                ClipboardPayload::Files { paths } => ctx.set_files(paths.clone()),
            };
            if write_res.is_ok() {
                state.mark_self_write();
                return Ok(());
            }
        }

        wl_cli::cli::write_payload(payload)?;
        state.mark_self_write();
        Ok(())
    }

    pub fn clear(state: &WaylandSeqState) -> Result<(), PlatformError> {
        if let Ok(ctx) = ClipboardContext::new()
            && ctx.clear().is_ok()
        {
            state.mark_self_write();
            return Ok(());
        }
        wl_cli::cli::clear()?;
        state.mark_self_write();
        Ok(())
    }

    fn sleep_interruptible(stop: &AtomicBool, total_ms: u64) -> bool {
        let mut remaining = total_ms;
        while remaining > 0 {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            let step = remaining.min(50);
            std::thread::sleep(Duration::from_millis(step));
            remaining = remaining.saturating_sub(step);
        }
        !stop.load(Ordering::Acquire)
    }

    fn probe_wayland_snapshot(
        ctx: &ClipboardContext,
        previous: Option<&WaylandProbeSnapshot>,
        throttle: &mut WaylandImagePollThrottle,
    ) -> Option<WaylandProbeSnapshot> {
        let formats = ctx.available_formats().ok()?;
        let formats_hash = compute_formats_hash(&formats)?;
        let probe_mimes = collect_probe_mimes(&formats);

        let mut light_buffers: Vec<(&'static str, Vec<u8>)> = Vec::with_capacity(probe_mimes.len());
        let mut has_image_png = false;

        for mime in probe_mimes {
            if mime == "image/png" {
                has_image_png = true;
                continue;
            }
            let bytes = if mime == "text/plain" {
                ctx.get_text().ok().map(String::into_bytes)
            } else {
                ctx.get_buffer(mime).ok()
            };
            if let Some(data) = bytes {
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
            compute_probe_fingerprint(&formats, &borrowed_light)
        };

        let same_formats_and_light = previous.is_some_and(|prev| {
            prev.formats_hash == formats_hash && prev.light_fingerprint == light_fingerprint
        });

        let image_fingerprint = if !has_image_png {
            None
        } else if !same_formats_and_light {
            throttle.reset();
            ctx.get_buffer("image/png")
                .ok()
                .and_then(|raw| compute_probe_fingerprint(&formats, &[("image/png", &raw)]))
        } else if !light_buffers.is_empty() {
            previous.and_then(|prev| prev.image_fingerprint)
        } else if throttle.should_probe_image_now() {
            let next_img = ctx
                .get_buffer("image/png")
                .ok()
                .and_then(|raw| compute_probe_fingerprint(&formats, &[("image/png", &raw)]));
            if previous.is_some_and(|prev| prev.image_fingerprint == next_img) {
                throttle.record_image_unchanged();
            } else {
                throttle.reset();
            }
            next_img
        } else {
            previous.and_then(|prev| prev.image_fingerprint)
        };

        Some(WaylandProbeSnapshot {
            formats_hash,
            light_fingerprint,
            image_fingerprint,
        })
    }

    pub fn start_watcher(
        callback: ClipboardEventCallback,
        state: Arc<WaylandSeqState>,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);

        std::thread::Builder::new()
            .name("cbx-linux-wayland-clip-watch".to_owned())
            .spawn(move || {
                const POLL_INTERVAL_MS: u64 = 350;
                let mut throttle = WaylandImagePollThrottle::default();
                let mut last_snapshot = ClipboardContext::new()
                    .ok()
                    .and_then(|ctx| probe_wayland_snapshot(&ctx, None, &mut throttle));

                while !stop_worker.load(Ordering::Acquire) {
                    if !sleep_interruptible(&stop_worker, POLL_INTERVAL_MS) {
                        return;
                    }
                    let Ok(ctx) = ClipboardContext::new() else {
                        continue;
                    };
                    let next = probe_wayland_snapshot(&ctx, last_snapshot.as_ref(), &mut throttle);
                    if next != last_snapshot {
                        let has_content = next.is_some();
                        last_snapshot = next;
                        throttle.reset();
                        let _ = state.bump();
                        if !has_content || state.is_within_self_write_window() {
                            continue;
                        }
                        if probe_privacy() != PrivacyProbeVerdict::AllowCapture {
                            continue;
                        }
                        if let Ok(Some(payload)) = read_snapshot() {
                            let now_ms = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_millis() as i64)
                                .unwrap_or(0);
                            callback(CapturedClipboardEvent {
                                payload,
                                source_app_name: None,
                                source_app_id: None,
                                captured_at_ms: now_ms,
                            });
                        }
                    }
                }
            })
            .map_err(|err| {
                PlatformError::Clipboard(format!("spawn Wayland clipboard watcher failed: {err}"))
            })?;

        Ok(ClipboardWatchHandle::new(move || {
            stop.store(true, Ordering::Release);
        }))
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::sync::Arc;

    use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
    use cbx_plat_clipboard::{ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict};

    use crate::WaylandSeqState;

    pub fn watch_mode() -> ClipboardWatchMode {
        ClipboardWatchMode::WaylandDataControlEventStream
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
        state: &WaylandSeqState,
    ) -> Result<(), PlatformError> {
        state.mark_self_write();
        Err(PlatformError::Unsupported("not Linux Wayland".to_owned()))
    }
    pub fn clear(state: &WaylandSeqState) -> Result<(), PlatformError> {
        state.mark_self_write();
        Ok(())
    }
    pub fn start_watcher(
        _callback: ClipboardEventCallback,
        _state: Arc<WaylandSeqState>,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        Ok(ClipboardWatchHandle::noop())
    }
}

impl ClipboardBackend for LinuxWaylandClipboardBackend {
    fn watch_mode(&self) -> ClipboardWatchMode {
        imp::watch_mode()
    }

    fn sequence_number(&self) -> Option<u64> {
        let seq = self.state.seq.load(Ordering::Acquire);
        (seq != 0).then_some(seq)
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
        WaylandImagePollThrottle, collect_probe_mimes, compute_probe_fingerprint,
        evaluate_wayland_mime_types,
    };
    use crate::wl_cli::{encode_uri_list_for_wayland, parse_mime_type_list, parse_uri_list_paths};

    #[test]
    fn wayland_privacy_probe_and_cli_uri_codecs_handle_password_hints_and_spaces() {
        let types = parse_mime_type_list("text/plain\nx-kde-passwordManagerHint\n");
        assert_eq!(
            evaluate_wayland_mime_types(&types),
            PrivacyProbeVerdict::SkipConfidential
        );
        assert_eq!(
            evaluate_wayland_mime_types(&["text/plain;charset=utf-8", "text/html"]),
            PrivacyProbeVerdict::AllowCapture
        );

        let encoded = encode_uri_list_for_wayland(&["/tmp/my shot.png".to_owned()]);
        assert_eq!(encoded, "file:///tmp/my%20shot.png\r\n");
        assert_eq!(
            parse_uri_list_paths("# comment\nfile:///tmp/my%20shot.png\r\n"),
            vec!["/tmp/my shot.png".to_owned()]
        );
    }

    #[test]
    fn wayland_fingerprint_and_adaptive_image_throttle_detect_changes_without_idle_churn() {
        let formats = vec!["image/png".to_owned()];
        assert_eq!(collect_probe_mimes(&formats), vec!["image/png"]);

        let mut big_a = vec![0x33u8; 64 * 1024];
        let mut big_b = big_a.clone();
        big_b[32 * 1024] = 0xAA;
        let fp_a = compute_probe_fingerprint(&formats, &[("image/png", &big_a)]);
        let fp_b = compute_probe_fingerprint(&formats, &[("image/png", &big_b)]);
        assert_ne!(fp_a, fp_b);
        big_a.push(1);
        assert_ne!(
            fp_a,
            compute_probe_fingerprint(&formats, &[("image/png", &big_a)])
        );

        let mut throttle = WaylandImagePollThrottle::default();
        assert_eq!(throttle.current_stride(), 1);
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert_eq!(throttle.current_stride(), 3);
        assert!(!throttle.should_probe_image_now());
        assert!(!throttle.should_probe_image_now());
        assert!(throttle.should_probe_image_now());
        throttle.reset();
        assert_eq!(throttle.current_stride(), 1);
    }
}
