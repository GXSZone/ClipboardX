//! Wayland clipboard confidentiality MIME detection, PNG IHDR bounds check,
//! sampled change fingerprinting, and adaptive idle-image polling throttle.

use cbx_plat_clipboard::PrivacyProbeVerdict;
use sha2::{Digest, Sha256};

/// Byte length threshold above which Wayland change probing hashes head/mid/tail slices
/// instead of hashing multi-megabyte raw image payloads in full.
const WAYLAND_SAMPLE_THRESHOLD: usize = 16 * 1024;
const WAYLAND_SAMPLE_SLICE: usize = 4 * 1024;

/// Hard decoded pixel count ceiling (25 MP) preventing decompression bombs.
pub const MAX_IMAGE_DECODE_PIXELS: u64 = 25_000_000;
/// Hard single-axis pixel ceiling before refusing decode.
pub const MAX_IMAGE_DECODE_DIMENSION: u32 = 12_000;

const PNG_MAGIC_HEADER: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Linux Wayland clipboard MIME types advertised by password managers to suppress history capture.
pub const WAYLAND_CONFIDENTIAL_MIME_TYPES: &[&str] = &[
    "x-kde-passwordManagerHint",
    "application/x-keepassxc-secret",
    "application/x-bitwarden-secret",
    "application/x-copyq-secret",
    "application/x-copyq-hidden",
    "application/x-gnome-password",
    "net.antelle.keeweb",
];

/// Returns `true` when `mime` matches a known password-manager confidentiality MIME hint.
pub fn is_wayland_confidential_mime(mime: &str) -> bool {
    let trimmed = mime.trim();
    WAYLAND_CONFIDENTIAL_MIME_TYPES
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(trimmed))
}

/// Evaluates advertised Wayland MIME types into a [`PrivacyProbeVerdict`].
pub fn evaluate_wayland_mime_types<S: AsRef<str>>(mimes: &[S]) -> PrivacyProbeVerdict {
    if mimes
        .iter()
        .any(|m| is_wayland_confidential_mime(m.as_ref()))
    {
        PrivacyProbeVerdict::SkipConfidential
    } else {
        PrivacyProbeVerdict::AllowCapture
    }
}

/// Extracts `(width, height)` from a valid PNG IHDR header without decoding pixel data.
pub fn read_png_ihdr_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    if raw.len() < 24 || !raw.starts_with(PNG_MAGIC_HEADER) || &raw[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]);
    let height = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

/// Validates image dimensions against anti-OOM decompression-bomb ceilings.
pub const fn dimensions_within_decode_budget(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_IMAGE_DECODE_DIMENSION
        && height <= MAX_IMAGE_DECODE_DIMENSION
        && (width as u64).saturating_mul(height as u64) <= MAX_IMAGE_DECODE_PIXELS
}

/// Adaptive throttle state for stationary pure-image Wayland clipboard payloads so idle
/// screenshots are not hauled across Wayland IPC every tick.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WaylandImagePollThrottle {
    unchanged_image_probes: u32,
    ticks_since_image_probe: u32,
}

impl WaylandImagePollThrottle {
    /// Returns the number of base ticks between consecutive `image/png` probes while stationary.
    pub const fn current_stride(&self) -> u32 {
        match self.unchanged_image_probes {
            0..=1 => 1,
            2..=5 => 3,
            _ => 6,
        }
    }

    pub fn should_probe_image_now(&mut self) -> bool {
        self.ticks_since_image_probe = self.ticks_since_image_probe.saturating_add(1);
        if self.ticks_since_image_probe >= self.current_stride() {
            self.ticks_since_image_probe = 0;
            true
        } else {
            false
        }
    }

    pub fn record_image_unchanged(&mut self) {
        self.unchanged_image_probes = self.unchanged_image_probes.saturating_add(1);
    }

    pub fn reset(&mut self) {
        self.unchanged_image_probes = 0;
        self.ticks_since_image_probe = 0;
    }
}

/// Selects the ordered MIME types to probe for Wayland clipboard change detection.
pub fn collect_probe_mimes(formats: &[String]) -> Vec<&'static str> {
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

/// Computes an order-invariant SHA-256 digest of advertised MIME types.
pub fn compute_formats_hash(formats: &[String]) -> Option<[u8; 32]> {
    if formats.is_empty() {
        return None;
    }
    let mut sorted: Vec<&str> = formats.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();

    let mut hasher = Sha256::new();
    hasher.update(b"formats:");
    for fmt in sorted {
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

/// Computes a fast SHA-256 change fingerprint over advertised formats and sampled payload slices.
pub fn compute_probe_fingerprint(
    formats: &[String],
    buffers: &[(&str, &[u8])],
) -> Option<[u8; 32]> {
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
