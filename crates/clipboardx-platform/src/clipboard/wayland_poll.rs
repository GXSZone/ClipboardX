#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::thread;

#[cfg(target_os = "linux")]
use clipboard_rs::{Clipboard, ClipboardContext, ClipboardHandler};
#[cfg(target_os = "linux")]
use clipboardx_model::PlatformError;
use sha2::{Digest, Sha256};

#[cfg(target_os = "linux")]
use super::{HandlerAdapter, sleep_interruptible};

/// Byte length threshold above which Wayland change probing hashes head/mid/tail slices
/// instead of hashing multi-megabyte raw image payloads in full.
const WAYLAND_SAMPLE_THRESHOLD: usize = 16 * 1024;
const WAYLAND_SAMPLE_SLICE: usize = 4 * 1024;

/// Adaptive throttle state for Wayland pure-image clipboard polling so stationary multi-megabyte
/// screenshots do not repeatedly haul raw `image/png` bytes over Wayland IPC every 350ms.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct WaylandImagePollThrottle {
    unchanged_image_probes: u32,
    ticks_since_image_probe: u32,
}

impl WaylandImagePollThrottle {
    /// Returns the number of base ticks to wait between consecutive `image/png` buffer probes
    /// while the clipboard MIME list remains unchanged.
    const fn current_stride(&self) -> u32 {
        match self.unchanged_image_probes {
            0..=1 => 1, // 350ms right after a change so rapid back-to-back screenshots catch fast
            2..=5 => 3, // 1050ms once stationary
            _ => 6,     // 2100ms while idle on the same image
        }
    }

    fn should_probe_image_now(&mut self) -> bool {
        self.ticks_since_image_probe = self.ticks_since_image_probe.saturating_add(1);
        if self.ticks_since_image_probe >= self.current_stride() {
            self.ticks_since_image_probe = 0;
            true
        } else {
            false
        }
    }

    fn record_image_unchanged(&mut self) {
        self.unchanged_image_probes = self.unchanged_image_probes.saturating_add(1);
    }

    fn reset(&mut self) {
        self.unchanged_image_probes = 0;
        self.ticks_since_image_probe = 0;
    }
}

const fn should_resync_wayland_baseline(
    was_paused: bool,
    seen_epoch: u64,
    current_epoch: u64,
) -> bool {
    was_paused || current_epoch != seen_epoch
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct WaylandProbeSnapshot {
    formats_hash: [u8; 32],
    light_fingerprint: Option<[u8; 32]>,
    image_fingerprint: Option<[u8; 32]>,
}

/// On Linux Wayland (`wlr-data-control` / `ext-data-control`), `clipboard-rs`'s built-in watcher
/// only compares MIME type lists and plain text, which misses consecutive copies of different
/// `image/png` images or `text/uri-list` file selections. This lightweight watcher probes MIME
/// lists and text-class payloads first, and throttles/samples pure-image `image/png` probes
/// without ever decoding PNG pixels when idle.
#[cfg(target_os = "linux")]
pub(super) fn start_wayland_polling_watcher(
    initial_ctx: ClipboardContext,
    mut handler: HandlerAdapter,
) -> Result<Arc<AtomicBool>, PlatformError> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop_flag);

    thread::Builder::new()
        .name("clipboardx-wayland-watcher".to_owned())
        .spawn(move || {
            const POLL_INTERVAL_MS: u64 = 350;

            let mut throttle = WaylandImagePollThrottle::default();
            let mut was_paused = handler.gate.is_paused();
            let mut seen_resume_epoch = handler.gate.resume_baseline_epoch();
            let mut last_snapshot = if was_paused {
                None
            } else {
                probe_wayland_snapshot(&initial_ctx, None, &mut throttle)
            };
            drop(initial_ctx);

            while !stop_worker.load(Ordering::Acquire) {
                if !sleep_interruptible(&stop_worker, POLL_INTERVAL_MS) {
                    return;
                }

                // Zero clipboard I/O while paused.
                if handler.gate.is_paused() {
                    was_paused = true;
                    continue;
                }

                let current_epoch = handler.gate.resume_baseline_epoch();
                let Ok(ctx) = ClipboardContext::new() else {
                    continue;
                };
                if should_resync_wayland_baseline(was_paused, seen_resume_epoch, current_epoch) {
                    throttle.reset();
                    last_snapshot = probe_wayland_snapshot(&ctx, None, &mut throttle);
                    was_paused = false;
                    seen_resume_epoch = current_epoch;
                    continue;
                }

                let next_snapshot =
                    probe_wayland_snapshot(&ctx, last_snapshot.as_ref(), &mut throttle);
                if next_snapshot != last_snapshot {
                    let has_content = next_snapshot.is_some();
                    last_snapshot = next_snapshot;
                    throttle.reset();
                    if has_content {
                        handler.on_clipboard_change();
                    }
                }
            }
        })
        .map_err(|err| {
            PlatformError::Clipboard(format!("spawn wayland watcher thread failed: {err}"))
        })?;

    Ok(stop_flag)
}

#[cfg(target_os = "linux")]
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

    // Only pull raw `image/png` bytes when `image/png` is advertised AND either:
    // - the MIME set / light payloads changed, OR
    // - no text/HTML/URI-list payload exists and the adaptive image throttle permits a probe.
    let image_fingerprint = if !has_image_png {
        None
    } else if !same_formats_and_light {
        throttle.reset();
        ctx.get_buffer("image/png")
            .ok()
            .and_then(|raw| compute_probe_fingerprint(&formats, &[("image/png", raw.as_slice())]))
    } else if !light_buffers.is_empty() {
        // Rich text / HTML / URI-list alongside an auxiliary bitmap: avoid pulling multi-MB PNGs
        // on every idle tick when the text/HTML representation is completely unchanged.
        previous.and_then(|prev| prev.image_fingerprint)
    } else if throttle.should_probe_image_now() {
        let next_img_fp = ctx
            .get_buffer("image/png")
            .ok()
            .and_then(|raw| compute_probe_fingerprint(&formats, &[("image/png", raw.as_slice())]));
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

fn collect_probe_mimes(formats: &[String]) -> Vec<&'static str> {
    let mut selected = Vec::with_capacity(5);
    if formats.iter().any(|f| f == "text/uri-list") {
        selected.push("text/uri-list");
    }
    if formats.iter().any(|f| f.starts_with("text/plain")) {
        selected.push("text/plain");
    }
    if formats.iter().any(|f| f == "text/html") {
        selected.push("text/html");
    }
    if formats.iter().any(|f| f == "text/rtf") {
        selected.push("text/rtf");
    }
    if formats.iter().any(|f| f == "image/png") {
        selected.push("image/png");
    }
    selected
}

fn compute_formats_hash(formats: &[String]) -> Option<[u8; 32]> {
    if formats.is_empty() {
        return None;
    }
    let mut sorted_formats: Vec<&str> = formats.iter().map(String::as_str).collect();
    sorted_formats.sort_unstable();
    sorted_formats.dedup();

    let mut hasher = Sha256::new();
    hasher.update(b"formats:");
    for fmt in sorted_formats {
        hasher.update((fmt.len() as u64).to_le_bytes());
        hasher.update(fmt.as_bytes());
    }
    Some(hasher.finalize().into())
}

fn update_sampled_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    if bytes.len() <= WAYLAND_SAMPLE_THRESHOLD {
        hasher.update(bytes);
        return;
    }
    let mid_start = bytes.len() / 2 - WAYLAND_SAMPLE_SLICE / 2;
    let tail_start = bytes.len() - WAYLAND_SAMPLE_SLICE;
    hasher.update(&bytes[..WAYLAND_SAMPLE_SLICE]);
    hasher.update(&bytes[mid_start..mid_start + WAYLAND_SAMPLE_SLICE]);
    hasher.update(&bytes[tail_start..]);
}

fn compute_probe_fingerprint(formats: &[String], buffers: &[(&str, &[u8])]) -> Option<[u8; 32]> {
    let formats_hash = compute_formats_hash(formats)?;

    let mut hasher = Sha256::new();
    hasher.update(b"formats_digest:");
    hasher.update(formats_hash);
    hasher.update(b"payloads:");
    for (mime, bytes) in buffers {
        hasher.update((mime.len() as u64).to_le_bytes());
        hasher.update(mime.as_bytes());
        update_sampled_bytes(&mut hasher, bytes);
    }
    Some(hasher.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_fingerprint_detects_consecutive_different_png_images_including_large_buffers() {
        let formats = vec!["image/png".to_owned()];
        assert_eq!(collect_probe_mimes(&formats), vec!["image/png"]);

        let png_a = b"\x89PNG\r\n\x1a\nfirst-screenshot-bytes";
        let png_b = b"\x89PNG\r\n\x1a\nsecond-screenshot-bytes";

        let fp_a1 = compute_probe_fingerprint(&formats, &[("image/png", png_a)]);
        let fp_a2 = compute_probe_fingerprint(&formats, &[("image/png", png_a)]);
        let fp_b = compute_probe_fingerprint(&formats, &[("image/png", png_b)]);

        assert!(fp_a1.is_some());
        assert_eq!(fp_a1, fp_a2);
        assert_ne!(fp_a1, fp_b);

        // Oversized (>16KiB) buffers sample length + head + mid + tail without full-buffer hashing.
        let mut big_a = vec![0x42u8; 64 * 1024];
        let mut big_b = big_a.clone();
        big_b[32 * 1024] = 0x99;
        let big_fp_a = compute_probe_fingerprint(&formats, &[("image/png", &big_a)]);
        let big_fp_b = compute_probe_fingerprint(&formats, &[("image/png", &big_b)]);
        assert_ne!(big_fp_a, big_fp_b);

        big_a.push(0x00);
        let big_fp_len_changed = compute_probe_fingerprint(&formats, &[("image/png", &big_a)]);
        assert_ne!(big_fp_a, big_fp_len_changed);
    }

    #[test]
    fn wayland_image_poll_throttle_backs_off_when_stationary_and_resets_on_change() {
        let mut throttle = WaylandImagePollThrottle::default();
        assert_eq!(throttle.current_stride(), 1);
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();

        // Now stationary: stride expands to 3 ticks.
        assert_eq!(throttle.current_stride(), 3);
        assert!(!throttle.should_probe_image_now());
        assert!(!throttle.should_probe_image_now());
        assert!(throttle.should_probe_image_now());

        for _ in 0..5 {
            throttle.record_image_unchanged();
        }
        assert_eq!(throttle.current_stride(), 6);

        throttle.reset();
        assert_eq!(throttle.current_stride(), 1);
        assert!(throttle.should_probe_image_now());
    }

    #[test]
    fn wayland_fingerprint_detects_consecutive_different_files_and_rich_text() {
        let file_formats = vec!["text/uri-list".to_owned()];
        let f1 =
            compute_probe_fingerprint(&file_formats, &[("text/uri-list", b"file:///tmp/a.png")]);
        let f2 =
            compute_probe_fingerprint(&file_formats, &[("text/uri-list", b"file:///tmp/b.png")]);
        assert_ne!(f1, f2);

        let rich_formats = vec![
            "text/plain;charset=utf-8".to_owned(),
            "text/html".to_owned(),
        ];
        assert_eq!(
            collect_probe_mimes(&rich_formats),
            vec!["text/plain", "text/html"]
        );
        let r1 = compute_probe_fingerprint(
            &rich_formats,
            &[("text/plain", b"hello"), ("text/html", b"<b>hello</b>")],
        );
        let r2 = compute_probe_fingerprint(
            &rich_formats,
            &[("text/plain", b"hello"), ("text/html", b"<i>hello</i>")],
        );
        assert_ne!(r1, r2);
        assert!(compute_probe_fingerprint(&[], &[]).is_none());
    }

    #[test]
    fn wayland_fingerprint_is_format_order_invariant_and_detects_single_byte_png_change() {
        let formats_a = vec![
            "text/html".to_owned(),
            "image/png".to_owned(),
            "text/plain;charset=utf-8".to_owned(),
        ];
        let formats_b = vec![
            "text/plain;charset=utf-8".to_owned(),
            "image/png".to_owned(),
            "text/html".to_owned(),
            "image/png".to_owned(),
        ];
        let png_one = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDRpayload-01";
        let png_two = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDRpayload-02";

        let fp_order_a = compute_probe_fingerprint(
            &formats_a,
            &[("text/plain", b"cap"), ("image/png", png_one)],
        );
        let fp_order_b = compute_probe_fingerprint(
            &formats_b,
            &[("text/plain", b"cap"), ("image/png", png_one)],
        );
        assert_eq!(fp_order_a, fp_order_b);

        let fp_changed_png = compute_probe_fingerprint(
            &formats_a,
            &[("text/plain", b"cap"), ("image/png", png_two)],
        );
        assert_ne!(fp_order_a, fp_changed_png);

        let collision_a = compute_probe_fingerprint(&formats_a, &[("a", b"bc")]);
        let collision_b = compute_probe_fingerprint(&formats_a, &[("ab", b"c")]);
        assert_ne!(collision_a, collision_b);
    }

    #[test]
    fn wayland_resume_resync_triggers_on_pause_or_epoch_change() {
        assert!(!should_resync_wayland_baseline(false, 2, 2));
        assert!(should_resync_wayland_baseline(true, 2, 2));
        assert!(should_resync_wayland_baseline(false, 2, 3));
    }
}
