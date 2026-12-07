//! Zero-copy PNG IHDR passthrough, decompression-bomb bounds, IM chat image promotion,
//! payload fingerprinting, and Wayland polling probe helpers.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use cbx_model::{ClipboardPayload, extract_visible_text_from_html, is_network_unc_path};
use image::ImageFormat;
use sha2::{Digest, Sha256};

use crate::html_codec::{
    apply_text_budget, has_substantive_html, has_substantive_rtf, hex_nibble,
    prefer_rich_text_over_image,
};

/// Hard decoded pixel count ceiling (`25 MP`, ~100 MiB RGBA peak) to prevent decompression bombs.
pub const MAX_IMAGE_DECODE_PIXELS: u64 = 25_000_000;
/// Hard single-axis pixel ceiling before refusing decode.
pub const MAX_IMAGE_DECODE_DIMENSION: u32 = 12_000;
/// Standard 8-byte PNG signature.
pub const PNG_MAGIC_HEADER: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

const MAX_IMAGE_FILE_OCR_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;
const MAX_REENCODED_IMAGE_EDGE: u32 = 2560;
const IMAGE_FILE_READ_ATTEMPTS: usize = 3;
const IMAGE_FILE_READ_RETRY_DELAY: Duration = Duration::from_millis(35);

const WAYLAND_SAMPLE_THRESHOLD: usize = 16 * 1024;
const WAYLAND_SAMPLE_SLICE: usize = 4 * 1024;

const IM_APP_KEYWORDS: &[&str] = &[
    "wechat", "weixin", "wxwork", "wecom", "qq", "qqnt", "tim", "feishu", "lark", "dingtalk",
    "telegram", "discord", "slack", "whatsapp", "line",
];

const IM_CACHE_PATH_HINTS: &[&str] = &[
    "xwechat_files",
    "wechat files",
    "tencent files",
    "wxwork",
    "larkshell",
    "feishu",
    "dingtalk",
    "telegram desktop",
];

const FILE_MANAGER_APP_KEYWORDS: &[&str] = &[
    "explorer",
    "finder",
    "nautilus",
    "dolphin",
    "thunar",
    "nemo",
    "pcmanfm",
    "totalcmd",
    "dopus",
    "q-dir",
    "xyplorer",
    "onecommander",
];

#[derive(Debug, PartialEq, Eq)]
enum PngPassthroughResult {
    Passthrough {
        payload: ClipboardPayload,
        hash: String,
    },
    Oversized {
        width: u32,
        height: u32,
    },
    Fallback,
}

/// Extracts `(width, height)` directly from a valid 24-byte PNG + IHDR header without pixel decoding.
pub fn read_png_ihdr_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    if raw.len() < 24 || !raw.starts_with(PNG_MAGIC_HEADER) || &raw[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]);
    let h = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]);
    (w > 0 && h > 0).then_some((w, h))
}

/// Validates decoded dimensions against anti-OOM decompression-bomb bounds.
pub fn dimensions_within_decode_budget(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_IMAGE_DECODE_DIMENSION
        && height <= MAX_IMAGE_DECODE_DIMENSION
        && u64::from(width).saturating_mul(u64::from(height)) <= MAX_IMAGE_DECODE_PIXELS
}

fn try_extract_passthrough_png_payload(raw_bytes: Vec<u8>) -> PngPassthroughResult {
    let Some((width, height)) = read_png_ihdr_dimensions(&raw_bytes) else {
        return PngPassthroughResult::Fallback;
    };
    if !dimensions_within_decode_budget(width, height) {
        return PngPassthroughResult::Oversized { width, height };
    }
    let payload = ClipboardPayload::Image {
        png_bytes: raw_bytes,
        width,
        height,
    };
    let hash = payload_hash(&payload);
    PngPassthroughResult::Passthrough { payload, hash }
}

/// Resolves an image clipboard payload via zero-copy PNG passthrough or bounded fallback decoding.
pub fn resolve_clipboard_image_payload<F>(
    native_png_bytes: Option<Vec<u8>>,
    fallback_decode: F,
) -> Option<(ClipboardPayload, String)>
where
    F: FnOnce() -> Option<(ClipboardPayload, String)>,
{
    if let Some(raw_png) = native_png_bytes {
        match try_extract_passthrough_png_payload(raw_png) {
            PngPassthroughResult::Passthrough { payload, hash } => {
                return Some((payload, hash));
            }
            PngPassthroughResult::Oversized { width, height } => {
                tracing::warn!(
                    width,
                    height,
                    "skipping oversized native PNG clipboard payload before decode to prevent OOM"
                );
                return None;
            }
            PngPassthroughResult::Fallback => {}
        }
    }
    fallback_decode()
}

/// Outcome of reading and classifying an OS clipboard transaction.
#[derive(Debug, PartialEq, Eq)]
pub enum ClipboardReadOutcome {
    Captured(ClipboardPayload, String),
    Skipped,
    Empty,
    TransientFailure,
}

/// Prioritizes rich text vs. image vs. plain text payloads under text budgets and ghost filters.
pub fn resolve_clipboard_text_or_image_payload<F>(
    plain: Option<String>,
    html: Option<String>,
    rtf: Option<String>,
    has_image: bool,
    deferred_word_link_object: bool,
    max_text_bytes: usize,
    read_image: F,
) -> ClipboardReadOutcome
where
    F: FnOnce() -> Option<(ClipboardPayload, String)>,
{
    let had_any_input = plain.is_some() || html.is_some() || rtf.is_some() || has_image;
    let (plain, html, rtf) = apply_text_budget(plain, html, rtf, max_text_bytes);
    // Backfill visible plain text when the source app populates HTML Format without CF_UNICODETEXT.
    let plain = match plain {
        Some(p) if !p.trim().is_empty() => Some(p),
        other => html
            .as_deref()
            .and_then(extract_visible_text_from_html)
            .or(other),
    };
    let allow_image_read = has_image && !deferred_word_link_object;

    if prefer_rich_text_over_image(
        plain.as_deref(),
        html.as_deref(),
        rtf.as_deref(),
        allow_image_read,
    ) {
        let payload = ClipboardPayload::RichText {
            plain: plain.unwrap_or_default(),
            html,
            rtf,
        };
        let hash = payload_hash(&payload);
        return ClipboardReadOutcome::Captured(payload, hash);
    }

    if allow_image_read && let Some((payload, hash)) = read_image() {
        return ClipboardReadOutcome::Captured(payload, hash);
    }

    match (plain, html, rtf) {
        (Some(p), None, None) => {
            if p.trim().is_empty() {
                ClipboardReadOutcome::Skipped
            } else {
                let payload = ClipboardPayload::Text { plain: p };
                let hash = payload_hash(&payload);
                ClipboardReadOutcome::Captured(payload, hash)
            }
        }
        (p_opt, h_opt, r_opt) if h_opt.is_some() || r_opt.is_some() => {
            let has_plain_content = p_opt.as_deref().is_some_and(|p| !p.trim().is_empty());
            let has_html_content = h_opt.as_deref().is_some_and(has_substantive_html);
            let has_rtf_content = r_opt.as_deref().is_some_and(has_substantive_rtf);
            if !has_plain_content && !has_html_content && !has_rtf_content {
                return ClipboardReadOutcome::Skipped;
            }
            let payload = ClipboardPayload::RichText {
                plain: p_opt.unwrap_or_default(),
                html: h_opt,
                rtf: r_opt,
            };
            let hash = payload_hash(&payload);
            ClipboardReadOutcome::Captured(payload, hash)
        }
        _ => {
            if had_any_input {
                ClipboardReadOutcome::Skipped
            } else {
                ClipboardReadOutcome::Empty
            }
        }
    }
}

/// Secondary re-encode-resilient fingerprint used on platforms without OS sequence counters.
pub fn secondary_payload_fingerprint(payload: &ClipboardPayload) -> Option<String> {
    match payload {
        ClipboardPayload::RichText { plain, .. } if !plain.is_empty() => {
            let mut hasher = Sha256::new();
            hasher.update(b"rich_plain:");
            hasher.update(plain.as_bytes());
            Some(format!("rich_plain:{}", hex::encode(hasher.finalize())))
        }
        ClipboardPayload::Image { width, height, .. } if *width > 0 && *height > 0 => {
            Some(format!("img_dims:{width}x{height}"))
        }
        _ => None,
    }
}

/// Computes the canonical SHA-256 content hash for any [`ClipboardPayload`].
pub fn payload_hash(payload: &ClipboardPayload) -> String {
    let mut hasher = Sha256::new();
    match payload {
        ClipboardPayload::Text { plain } => {
            hasher.update(b"text:");
            hasher.update(plain.as_bytes());
        }
        ClipboardPayload::RichText { plain, html, rtf } => {
            hasher.update(b"rich:");
            hasher.update(plain.as_bytes());
            if let Some(h) = html {
                hasher.update(h.as_bytes());
            }
            if let Some(r) = rtf {
                hasher.update(r.as_bytes());
            }
        }
        ClipboardPayload::Image { png_bytes, .. } => {
            hasher.update(b"img:");
            hasher.update(png_bytes);
        }
        ClipboardPayload::Files { paths } => {
            hasher.update(b"files:");
            for p in paths {
                hasher.update(p.as_bytes());
                hasher.update(b"\n");
            }
        }
    }
    hex::encode(hasher.finalize())
}

/// Returns `true` when the active source window is an OS/desktop file manager whose file
/// copy/paste operations should not pollute clipboard history.
pub fn is_file_manager_app(source_app_name: Option<&str>, source_app_id: Option<&str>) -> bool {
    [source_app_name, source_app_id]
        .into_iter()
        .flatten()
        .any(|raw| {
            let lower = raw.trim().to_ascii_lowercase();
            let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
            FILE_MANAGER_APP_KEYWORDS.iter().any(|kw| {
                stem == *kw
                    || stem.ends_with(&format!("\\{kw}"))
                    || stem.ends_with(&format!("/{kw}"))
            })
        })
}

/// Returns `true` when a single copied image file originates from an IM/collaboration app
/// (or its local cache directory) and should be promoted into `ClipboardPayload::Image`.
pub fn should_promote_image_file_to_image(
    source_app_name: Option<&str>,
    source_app_id: Option<&str>,
    path: &Path,
) -> bool {
    let matches_im_app = [source_app_name, source_app_id]
        .into_iter()
        .flatten()
        .any(|s| {
            let lower = s.to_ascii_lowercase();
            IM_APP_KEYWORDS.iter().any(|kw| lower.contains(kw))
        });
    if matches_im_app {
        return true;
    }
    let path_lower = path.to_string_lossy().to_ascii_lowercase();
    IM_CACHE_PATH_HINTS
        .iter()
        .any(|hint| path_lower.contains(hint))
}

/// Returns `true` when `path` carries a common raster image extension.
pub fn is_supported_image_file_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff"
    )
}

fn percent_decode_uri_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

pub(crate) fn normalize_local_file_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty()
        || trimmed.contains('\n')
        || trimmed.contains('\r')
        || is_network_unc_path(trimmed)
    {
        return None;
    }
    let decoded;
    let cleaned = if let Some(rest) = trimmed.strip_prefix("file:///") {
        let raw_slice = if rest.as_bytes().get(1) == Some(&b':') {
            rest
        } else {
            &trimmed["file://".len()..]
        };
        decoded = percent_decode_uri_path(raw_slice);
        decoded.as_str()
    } else if let Some(rest) = trimmed.strip_prefix("file://") {
        decoded = percent_decode_uri_path(rest);
        decoded.as_str()
    } else {
        trimmed
    };
    if is_network_unc_path(cleaned) {
        return None;
    }
    let path = PathBuf::from(cleaned);
    is_supported_image_file_path(&path).then_some(path)
}

/// Extracts a single local image file path from a clipboard payload for automatic OCR.
pub fn single_image_file_path_from_payload(payload: &ClipboardPayload) -> Option<PathBuf> {
    match payload {
        ClipboardPayload::Files { paths } if paths.len() == 1 => {
            normalize_local_file_path(&paths[0])
        }
        ClipboardPayload::Text { plain } => {
            let path = normalize_local_file_path(plain)?;
            path.is_file().then_some(path)
        }
        _ => None,
    }
}

fn read_bounded_image_file_bytes(path: &Path) -> Option<Vec<u8>> {
    if is_network_unc_path(&path.to_string_lossy()) {
        return None;
    }
    for attempt in 0..IMAGE_FILE_READ_ATTEMPTS {
        if let Ok(meta) = std::fs::metadata(path) {
            if !meta.is_file() || meta.len() > MAX_IMAGE_FILE_OCR_BYTES {
                return None;
            }
            if meta.len() > 0
                && let Ok(raw) = std::fs::read(path)
                && !raw.is_empty()
            {
                return Some(raw);
            }
        }
        if attempt + 1 < IMAGE_FILE_READ_ATTEMPTS {
            thread::sleep(IMAGE_FILE_READ_RETRY_DELAY);
        }
    }
    None
}

/// Reads a local image file (`<= 16 MiB`, `<= 25 MP`) with strict OOM decode guards and returns
/// PNG-encoded bytes along with `(width, height)`.
pub fn load_image_file_as_png_with_dims(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    if !is_supported_image_file_path(path) {
        return None;
    }
    let raw = read_bounded_image_file_bytes(path)?;
    if let Some((w, h)) = read_png_ihdr_dimensions(&raw) {
        return dimensions_within_decode_budget(w, h).then_some((raw, w, h));
    }

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);

    let mut header_reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    header_reader.limits(limits.clone());
    let (raw_w, raw_h) = header_reader.into_dimensions().ok()?;
    if !dimensions_within_decode_budget(raw_w, raw_h) {
        tracing::warn!(
            width = raw_w,
            height = raw_h,
            "skipping oversized image file decode to prevent OOM"
        );
        return None;
    }

    let mut decode_reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    decode_reader.limits(limits);
    let mut dyn_img = decode_reader.decode().ok()?;
    if dyn_img.width().max(dyn_img.height()) > MAX_REENCODED_IMAGE_EDGE {
        dyn_img = dyn_img.resize(
            MAX_REENCODED_IMAGE_EDGE,
            MAX_REENCODED_IMAGE_EDGE,
            image::imageops::FilterType::Triangle,
        );
    }
    let width = dyn_img.width();
    let height = dyn_img.height();
    let mut cursor = Cursor::new(Vec::new());
    dyn_img.write_to(&mut cursor, ImageFormat::Png).ok()?;
    Some((cursor.into_inner(), width, height))
}

/// Reads a local image file (`<= 16 MiB`) and returns PNG-encoded bytes suitable for OCR.
pub fn load_image_file_as_png_bytes(path: &Path) -> Option<Vec<u8>> {
    load_image_file_as_png_with_dims(path).map(|(bytes, _, _)| bytes)
}

/// Adaptive throttle state for Wayland pure-image clipboard polling.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WaylandImagePollThrottle {
    unchanged_image_probes: u32,
    ticks_since_image_probe: u32,
}

impl WaylandImagePollThrottle {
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

/// Returns `true` when a Wayland polling watcher must silently refresh its baseline snapshot.
pub const fn should_resync_wayland_baseline(
    was_paused: bool,
    seen_epoch: u64,
    current_epoch: u64,
) -> bool {
    was_paused || current_epoch != seen_epoch
}

/// Selects relevant MIME types to probe from an advertised Wayland format list.
pub fn collect_wayland_probe_mimes(formats: &[String]) -> Vec<&'static str> {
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

/// Computes an order-invariant SHA-256 digest over an advertised clipboard format list.
pub fn compute_wayland_formats_hash(formats: &[String]) -> Option<[u8; 32]> {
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

/// Computes a sampled SHA-256 change fingerprint across advertised formats and probed buffers.
pub fn compute_wayland_probe_fingerprint(
    formats: &[String],
    buffers: &[(&str, &[u8])],
) -> Option<[u8; 32]> {
    let formats_hash = compute_wayland_formats_hash(formats)?;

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
    use crate::html_codec::MAX_CLIP_TEXT_BYTES;

    fn make_synthetic_png_with_ihdr(width: u32, height: u32, extra_payload: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(33 + extra_payload.len());
        raw.extend_from_slice(PNG_MAGIC_HEADER);
        raw.extend_from_slice(&13u32.to_be_bytes());
        raw.extend_from_slice(b"IHDR");
        raw.extend_from_slice(&width.to_be_bytes());
        raw.extend_from_slice(&height.to_be_bytes());
        raw.extend_from_slice(&[8, 6, 0, 0, 0]);
        raw.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        raw.extend_from_slice(extra_payload);
        raw
    }

    #[test]
    fn native_png_passthrough_and_bomb_guard_behave_accurately() {
        let original = make_synthetic_png_with_ihdr(1920, 1080, b"exact-original-chunk-sentinel");
        let expected_bytes = original.clone();
        let mut fallback_called = false;
        let resolved = resolve_clipboard_image_payload(Some(original), || {
            fallback_called = true;
            None
        });
        assert!(!fallback_called);
        let expected_payload = ClipboardPayload::Image {
            png_bytes: expected_bytes,
            width: 1920,
            height: 1080,
        };
        let expected_hash = payload_hash(&expected_payload);
        assert_eq!(resolved, Some((expected_payload, expected_hash)));

        let bomb_mp = make_synthetic_png_with_ihdr(6_000, 5_000, b"tiny-compressed-bomb");
        let mut bomb_fallback = false;
        assert!(
            resolve_clipboard_image_payload(Some(bomb_mp), || {
                bomb_fallback = true;
                None
            })
            .is_none()
        );
        assert!(!bomb_fallback);
    }

    #[test]
    fn oversized_text_budget_and_deferred_word_link_object_guards_hold() {
        let outcome = resolve_clipboard_text_or_image_payload(
            Some("你好世界😀".to_owned()),
            Some("<table><tr><td>oversized-html-table</td></tr></table>".to_owned()),
            Some(r"{\rtf1\ansi oversized-rtf-document-content}".to_owned()),
            false,
            false,
            10,
            || None,
        );
        let expected_payload = ClipboardPayload::Text {
            plain: "你好世".to_owned(),
        };
        let expected_hash = payload_hash(&expected_payload);
        assert_eq!(
            outcome,
            ClipboardReadOutcome::Captured(expected_payload, expected_hash)
        );

        let mut image_reader_called = false;
        let deferred = resolve_clipboard_text_or_image_payload(
            None,
            None,
            None,
            true,
            true,
            MAX_CLIP_TEXT_BYTES,
            || {
                image_reader_called = true;
                None
            },
        );
        assert!(!image_reader_called);
        assert_eq!(deferred, ClipboardReadOutcome::Skipped);
    }

    #[test]
    fn im_file_promotion_and_local_image_loading_work() {
        let single_file_uri = ClipboardPayload::Files {
            paths: vec!["file:///C:/Users/Demo/Lark/%E6%88%AA%E5%9B%BE%2001.webp".to_owned()],
        };
        assert_eq!(
            single_image_file_path_from_payload(&single_file_uri),
            Some(PathBuf::from("C:/Users/Demo/Lark/截图 01.webp"))
        );

        let dir =
            std::env::temp_dir().join(format!("cbx-plat-img-file-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let jpg_path = dir.join("chat_photo.jpg");
        let img = image::RgbImage::from_pixel(12, 8, image::Rgb([40, 120, 240]));
        assert!(img.save_with_format(&jpg_path, ImageFormat::Jpeg).is_ok());
        let loaded = load_image_file_as_png_with_dims(&jpg_path);
        assert!(loaded.is_some());
        if let Some((png_bytes, w, h)) = loaded {
            assert!(png_bytes.starts_with(PNG_MAGIC_HEADER));
            assert_eq!((w, h), (12, 8));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wayland_fingerprint_and_throttle_detect_changes_cleanly() {
        let formats = vec!["image/png".to_owned()];
        let fp_a = compute_wayland_probe_fingerprint(&formats, &[("image/png", b"png-1")]);
        let fp_b = compute_wayland_probe_fingerprint(&formats, &[("image/png", b"png-2")]);
        assert_ne!(fp_a, fp_b);

        let mut throttle = WaylandImagePollThrottle::default();
        assert_eq!(throttle.current_stride(), 1);
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert_eq!(throttle.current_stride(), 3);
        assert!(!throttle.should_probe_image_now());
        throttle.reset();
        assert_eq!(throttle.current_stride(), 1);
        assert!(should_resync_wayland_baseline(false, 2, 3));
    }

    #[test]
    fn html_only_clipboard_backfills_visible_plain_text_without_breaking_image_shells() {
        let cf_html = concat!(
            "Version:0.9\r\n",
            "StartHTML:0000000105\r\n",
            "EndHTML:0000000280\r\n",
            "StartFragment:0000000141\r\n",
            "EndFragment:0000000250\r\n",
            "<html><body><!--StartFragment--><p>Hello <b>HTML</b></p><div>Row &amp; 2</div><!--EndFragment--></body></html>"
        );
        let outcome = resolve_clipboard_text_or_image_payload(
            None,
            Some(cf_html.to_owned()),
            None,
            false,
            false,
            MAX_CLIP_TEXT_BYTES,
            || None,
        );
        let expected_payload = ClipboardPayload::RichText {
            plain: "Hello HTML\nRow & 2".to_owned(),
            html: Some(cf_html.to_owned()),
            rtf: None,
        };
        let expected_hash = payload_hash(&expected_payload);
        assert_eq!(
            outcome,
            ClipboardReadOutcome::Captured(expected_payload, expected_hash)
        );

        // Browser "Copy Image" carries a single <img> HTML shell without plain text; must still read image.
        let img_bytes = make_synthetic_png_with_ihdr(64, 64, b"img");
        let expected_img = ClipboardPayload::Image {
            png_bytes: img_bytes.clone(),
            width: 64,
            height: 64,
        };
        let expected_img_hash = payload_hash(&expected_img);
        let img_outcome = resolve_clipboard_text_or_image_payload(
            None,
            Some("<html><body><img src=\"https://cdn.example.com/a.png\" alt=\"pic\"/></body></html>".to_owned()),
            None,
            true,
            false,
            MAX_CLIP_TEXT_BYTES,
            || Some((expected_img.clone(), expected_img_hash.clone())),
        );
        assert_eq!(
            img_outcome,
            ClipboardReadOutcome::Captured(expected_img, expected_img_hash)
        );
    }

    #[test]
    fn unc_network_paths_skip_synchronous_disk_metadata_and_file_promotion() {
        for raw_unc in [
            r"\\nas-offline\design\banner.png",
            r"\\?\UNC\nas-offline\design\banner.png",
            "//nas-offline/design/banner.png",
            "file://nas-offline/design/banner.png",
        ] {
            let files_payload = ClipboardPayload::Files {
                paths: vec![raw_unc.to_owned()],
            };
            assert!(
                single_image_file_path_from_payload(&files_payload).is_none(),
                "expected UNC Files payload to skip synchronous local path promotion: {raw_unc}"
            );
            let text_payload = ClipboardPayload::Text {
                plain: raw_unc.to_owned(),
            };
            assert!(
                single_image_file_path_from_payload(&text_payload).is_none(),
                "expected UNC Text payload to skip synchronous is_file probe: {raw_unc}"
            );
            assert!(
                load_image_file_as_png_with_dims(Path::new(raw_unc)).is_none(),
                "expected UNC Path to skip synchronous fs::metadata probe: {raw_unc}"
            );
        }
    }
}
