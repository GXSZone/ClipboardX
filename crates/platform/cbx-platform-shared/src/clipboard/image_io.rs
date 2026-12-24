//! Zero-copy PNG IHDR passthrough, decompression-bomb bounds, IM chat image promotion,
//! payload fingerprinting, and Wayland polling probe helpers.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use crate::is_network_unc_path;
use cbx_domain::{ClipboardPayload, PlatformError, extract_visible_text_from_html};
use image::ImageFormat;
use sha2::{Digest, Sha256};

use super::html_codec::{
    apply_text_budget, decode_file_uri_path, has_substantive_html, has_substantive_rtf,
    prefer_rich_text_over_image,
};

/// Hard decoded pixel count ceiling (`25 MP`, ~100 MiB RGBA peak) to prevent decompression bombs.
pub const MAX_IMAGE_DECODE_PIXELS: u64 = 25_000_000;
/// Hard single-axis pixel ceiling before refusing decode.
pub const MAX_IMAGE_DECODE_DIMENSION: u32 = 12_000;
/// Standard 8-byte PNG signature.
pub const PNG_MAGIC_HEADER: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Maximum local image file byte size read for preview or OCR (`16 MiB`).
pub const MAX_IMAGE_FILE_READ_BYTES: u64 = 16 * 1024 * 1024;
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
            hasher.update((plain.len() as u64).to_le_bytes());
            hasher.update(plain.as_bytes());
            hasher.update([u8::from(html.is_some())]);
            if let Some(h) = html {
                hasher.update((h.len() as u64).to_le_bytes());
                hasher.update(h.as_bytes());
            }
            hasher.update([u8::from(rtf.is_some())]);
            if let Some(r) = rtf {
                hasher.update((r.len() as u64).to_le_bytes());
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
                hasher.update((p.len() as u64).to_le_bytes());
                hasher.update(p.as_bytes());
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
                    || stem.ends_with(&format!(".{kw}"))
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
            IM_APP_KEYWORDS.iter().any(|kw| {
                lower.match_indices(kw).any(|(i, _)| {
                    let before = i == 0 || !lower.as_bytes()[i - 1].is_ascii_alphanumeric();
                    let end = i + kw.len();
                    let after =
                        end == lower.len() || !lower.as_bytes()[end].is_ascii_alphanumeric();
                    before && after
                })
            })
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
    let cleaned = if trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
    {
        decoded = decode_file_uri_path(trimmed)?;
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

/// Encoded image containers a renderer decodes verbatim, so a local image file previews without
/// being re-encoded when its dimensions fit within the active GPU edge budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodedImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Bmp,
}

impl EncodedImageFormat {
    const fn tag_byte(self) -> u8 {
        match self {
            Self::Png => 1,
            Self::Jpeg => 2,
            Self::Webp => 3,
            Self::Gif => 4,
            Self::Bmp => 5,
        }
    }
}

/// Local image file whose header fits the bounded read and decode budgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewableImageFile {
    pub path: PathBuf,
    pub format: EncodedImageFormat,
    pub width: u32,
    pub height: u32,
    pub byte_len: u64,
    /// Nanoseconds since `UNIX_EPOCH` for the file's last-modified timestamp (`0` if unavailable).
    pub modified_unix_nanos: u128,
}

impl PreviewableImageFile {
    /// Returns a deterministic SHA-256 content-fingerprint key derived from path, file size,
    /// image dimensions, sniffed format, and modification timestamp so `ImageViewportState`
    /// preserves zoom/pan across unchanged redraws and resets cleanly if the file changes on disk.
    pub fn viewport_key(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"cbx-file-img-v1\0");
        hasher.update(self.path.to_string_lossy().as_bytes());
        hasher.update([0_u8, self.format.tag_byte()]);
        hasher.update(self.width.to_le_bytes());
        hasher.update(self.height.to_le_bytes());
        hasher.update(self.byte_len.to_le_bytes());
        hasher.update(self.modified_unix_nanos.to_le_bytes());
        let digest = hasher.finalize();
        let mut key = String::with_capacity(9 + digest.len() * 2);
        key.push_str("file-img:");
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut key, "{b:02x}");
        }
        key
    }
}

/// Probes a local image file from its header alone, sniffing the container from content rather
/// than the extension, and accepts it only within the `16 MiB` read and `25 MP` decode budgets.
/// Network shares are refused before any filesystem access so an offline NAS never blocks.
pub fn probe_previewable_image_file(path: &Path) -> Option<PreviewableImageFile> {
    if !is_supported_image_file_path(path) || is_network_unc_path(&path.to_string_lossy()) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_IMAGE_FILE_READ_BYTES {
        return None;
    }
    let modified_unix_nanos = meta
        .modified()
        .ok()
        .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let format = match reader.format()? {
        ImageFormat::Png => EncodedImageFormat::Png,
        ImageFormat::Jpeg => EncodedImageFormat::Jpeg,
        ImageFormat::WebP => EncodedImageFormat::Webp,
        ImageFormat::Gif => EncodedImageFormat::Gif,
        ImageFormat::Bmp => EncodedImageFormat::Bmp,
        _ => return None,
    };
    let (width, height) = reader.into_dimensions().ok()?;
    dimensions_within_decode_budget(width, height).then(|| PreviewableImageFile {
        path: path.to_path_buf(),
        format,
        width,
        height,
        byte_len: meta.len(),
        modified_unix_nanos,
    })
}

/// Reads a local image file's encoded bytes verbatim (`<= 16 MiB`, local paths only), retrying
/// briefly while a writer may still be flushing it.
pub fn read_bounded_image_file_bytes(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    if is_network_unc_path(&path.to_string_lossy()) {
        return None;
    }
    for attempt in 0..IMAGE_FILE_READ_ATTEMPTS {
        if let Ok(file) = std::fs::File::open(path)
            && let Ok(meta) = file.metadata()
        {
            if !meta.is_file() || meta.len() > MAX_IMAGE_FILE_READ_BYTES {
                return None;
            }
            if meta.len() > 0 {
                let mut raw = Vec::with_capacity(
                    usize::try_from(meta.len().min(MAX_IMAGE_FILE_READ_BYTES)).unwrap_or(0),
                );
                if file
                    .take(MAX_IMAGE_FILE_READ_BYTES.saturating_add(1))
                    .read_to_end(&mut raw)
                    .is_ok()
                    && !raw.is_empty()
                {
                    if raw.len() as u64 > MAX_IMAGE_FILE_READ_BYTES {
                        return None;
                    }
                    return Some(raw);
                }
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

/// Encodes an RGBA8 pixel buffer into PNG bytes under anti-OOM dimension budgets.
pub fn encode_rgba8_to_png(width: u32, height: u32, rgba: Vec<u8>) -> Option<(Vec<u8>, u32, u32)> {
    if !dimensions_within_decode_budget(width, height) {
        return None;
    }
    let expected_len =
        usize::try_from(u64::from(width).saturating_mul(u64::from(height)) * 4).ok()?;
    if rgba.len() < expected_len {
        return None;
    }
    let img = image::RgbaImage::from_raw(width, height, rgba)?;
    let mut cursor = Cursor::new(Vec::new());
    img.write_to(&mut cursor, ImageFormat::Png).ok()?;
    Some((cursor.into_inner(), width, height))
}

/// Decodes a Windows `CF_DIB` or `CF_DIBV5` memory block into `(png_bytes, width, height)` with
/// decompression-bomb protection and automatic 32-bit `BI_RGB` zero-alpha healing.
pub fn decode_win32_dib_to_png(dib_bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if dib_bytes.len() < 40 {
        return None;
    }
    let header_size =
        u32::from_le_bytes([dib_bytes[0], dib_bytes[1], dib_bytes[2], dib_bytes[3]]) as usize;
    if header_size < 40 || header_size > dib_bytes.len() {
        return None;
    }
    let raw_w = i32::from_le_bytes([dib_bytes[4], dib_bytes[5], dib_bytes[6], dib_bytes[7]]);
    let raw_h = i32::from_le_bytes([dib_bytes[8], dib_bytes[9], dib_bytes[10], dib_bytes[11]]);
    if raw_w <= 0 || raw_h == 0 {
        return None;
    }
    let width = u32::try_from(raw_w).ok()?;
    let top_down = raw_h < 0;
    let height = raw_h.unsigned_abs();
    if !dimensions_within_decode_budget(width, height) {
        tracing::warn!(
            width,
            height,
            "skipping oversized Win32 DIB clipboard payload before decode to prevent OOM"
        );
        return None;
    }

    let bpp = u16::from_le_bytes([dib_bytes[14], dib_bytes[15]]);
    let compression =
        u32::from_le_bytes([dib_bytes[16], dib_bytes[17], dib_bytes[18], dib_bytes[19]]);

    // Fast, exact path for 32-bit and 24-bit uncompressed BI_RGB (0) and 32-bit standard BGRA BI_BITFIELDS (3).
    let standard_bgra_bitfields_offset = if bpp == 32 && compression == 3 {
        let mask_pos = if header_size == 40 {
            Some((40usize, 52usize))
        } else if header_size >= 52 {
            Some((40usize, header_size))
        } else {
            None
        };
        mask_pos.and_then(|(m_off, px_off)| {
            if dib_bytes.len() < m_off + 12 {
                return None;
            }
            let r_mask = u32::from_le_bytes([
                dib_bytes[m_off],
                dib_bytes[m_off + 1],
                dib_bytes[m_off + 2],
                dib_bytes[m_off + 3],
            ]);
            let g_mask = u32::from_le_bytes([
                dib_bytes[m_off + 4],
                dib_bytes[m_off + 5],
                dib_bytes[m_off + 6],
                dib_bytes[m_off + 7],
            ]);
            let b_mask = u32::from_le_bytes([
                dib_bytes[m_off + 8],
                dib_bytes[m_off + 9],
                dib_bytes[m_off + 10],
                dib_bytes[m_off + 11],
            ]);
            (r_mask == 0x00FF_0000 && g_mask == 0x0000_FF00 && b_mask == 0x0000_00FF)
                .then_some(px_off)
        })
    } else {
        None
    };

    if (bpp == 32 && compression == 0)
        || (bpp == 24 && compression == 0)
        || standard_bgra_bitfields_offset.is_some()
    {
        let pixel_offset = standard_bgra_bitfields_offset.unwrap_or(header_size);
        let stride = (usize::from(bpp) * (width as usize)).div_ceil(32) * 4;
        let needed = pixel_offset.checked_add(stride.checked_mul(height as usize)?)?;
        if dib_bytes.len() < needed {
            return None;
        }

        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        let mut any_non_zero_alpha = false;

        for y in 0..(height as usize) {
            let src_row_idx = if top_down {
                y
            } else {
                (height as usize) - 1 - y
            };
            let src_start = pixel_offset + src_row_idx * stride;
            let dst_start = y * (width as usize) * 4;
            if bpp == 32 {
                let src_row = &dib_bytes[src_start..src_start + (width as usize) * 4];
                let dst_row = &mut rgba[dst_start..dst_start + (width as usize) * 4];
                let (src_px, _) = src_row.as_chunks::<4>();
                let (dst_px, _) = dst_row.as_chunks_mut::<4>();
                for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                    if s[3] != 0 {
                        any_non_zero_alpha = true;
                    }
                    *d = [s[2], s[1], s[0], s[3]];
                }
            } else {
                let src_row = &dib_bytes[src_start..src_start + (width as usize) * 3];
                let dst_row = &mut rgba[dst_start..dst_start + (width as usize) * 4];
                let (src_px, _) = src_row.as_chunks::<3>();
                let (dst_px, _) = dst_row.as_chunks_mut::<4>();
                for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                    *d = [s[2], s[1], s[0], 255];
                }
                any_non_zero_alpha = true;
            }
        }

        // Legacy Win32 GDI writers populate 32-bit BI_RGB with 0x00 in every alpha byte.
        if !any_non_zero_alpha {
            let (pixels, _) = rgba.as_chunks_mut::<4>();
            for px in pixels {
                px[3] = 255;
            }
        }
        return encode_rgba8_to_png(width, height, rgba);
    }

    // General fallback for indexed (1/4/8-bit), 16-bit, or BI_BITFIELDS DIBs via synthesized BMP file header.
    let clr_used =
        u32::from_le_bytes([dib_bytes[32], dib_bytes[33], dib_bytes[34], dib_bytes[35]]) as usize;
    let palette_entries = if bpp <= 8 {
        if clr_used > 0 {
            clr_used
        } else {
            1usize << usize::from(bpp)
        }
    } else {
        0
    };
    let mask_bytes = if header_size == 40 && compression == 3 {
        12usize
    } else if header_size == 40 && compression == 6 {
        16usize
    } else {
        0
    };
    let bf_off_bits = 14usize
        .saturating_add(header_size)
        .saturating_add(mask_bytes)
        .saturating_add(palette_entries.saturating_mul(4));
    let file_size = 14usize.saturating_add(dib_bytes.len());
    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(u32::try_from(file_size).ok()?).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(u32::try_from(bf_off_bits.min(file_size)).ok()?).to_le_bytes());
    bmp.extend_from_slice(dib_bytes);

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);

    let mut reader = image::ImageReader::with_format(Cursor::new(&bmp), ImageFormat::Bmp);
    reader.limits(limits);
    let decoded = reader.decode().ok()?.into_rgba8();
    let (w, h) = (decoded.width(), decoded.height());
    encode_rgba8_to_png(w, h, decoded.into_raw())
}

/// Encodes PNG bytes into a standard 40-byte `BITMAPINFOHEADER` 32-bit bottom-up BGRA `CF_DIB` buffer.
pub fn encode_png_to_win32_dib(png_bytes: &[u8]) -> Result<Vec<u8>, PlatformError> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);

    let mut reader = image::ImageReader::new(Cursor::new(png_bytes))
        .with_guessed_format()
        .map_err(|err| PlatformError::clipboard(format!("probe image format failed: {err}")))?;
    reader.limits(limits);
    let dyn_img = reader
        .decode()
        .map_err(|err| PlatformError::clipboard(format!("decode png for DIB failed: {err}")))?;
    let width = dyn_img.width();
    let height = dyn_img.height();
    if !dimensions_within_decode_budget(width, height) {
        return Err(PlatformError::clipboard(format!(
            "image dimensions {width}x{height} exceed clipboard budget"
        )));
    }
    let rgba = dyn_img.into_rgba8();
    let raw = rgba.as_raw();
    let row_bytes = (width as usize) * 4;
    let pixel_bytes = row_bytes * (height as usize);
    let mut dib = Vec::with_capacity(40 + pixel_bytes);

    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(width as i32).to_le_bytes());
    dib.extend_from_slice(&(height as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    dib.extend_from_slice(&2835u32.to_le_bytes()); // ~72 DPI
    dib.extend_from_slice(&2835u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    for y in (0..(height as usize)).rev() {
        let src_row = &raw[y * row_bytes..(y + 1) * row_bytes];
        let (pixels, _) = src_row.as_chunks::<4>();
        for &[r, g, b, a] in pixels {
            dib.extend_from_slice(&[b, g, r, a]);
        }
    }
    Ok(dib)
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

/// Pure state tracker for event-driven Wayland clipboard watch streams (`wl-paste --watch`).
///
/// Unlike polling loops, an event stream wakes only when the compositor advertises a selection
/// change. Explicitly distinguishes a known-empty initial clipboard (`new_active(None, epoch)`)
/// from a paused startup (`new_paused(epoch)`) and tracks `CaptureGate::resume_baseline_epoch()`,
/// so:
/// 1. Active empty startup captures the user's first normal copy immediately;
/// 2. Events while paused never probe clipboard contents and mark the baseline stale;
/// 3. The first non-paused event after any pause window or `resume_baseline_epoch` advance only
///    silently re-establishes the baseline (returning `false`), preventing deferred `wl-paste`
///    pipe notifications from capturing content copied while paused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaylandWatchStreamTracker<S> {
    needs_baseline_resync: bool,
    seen_resume_epoch: u64,
    last_snapshot: Option<S>,
}

impl<S: PartialEq> WaylandWatchStreamTracker<S> {
    /// Initializes the stream tracker for an active (unpaused) watcher whose initial clipboard
    /// snapshot (`None` when the clipboard started empty) and `resume_baseline_epoch` are known.
    pub const fn new_active(initial_snapshot: Option<S>, initial_resume_epoch: u64) -> Self {
        Self {
            needs_baseline_resync: false,
            seen_resume_epoch: initial_resume_epoch,
            last_snapshot: initial_snapshot,
        }
    }

    /// Initializes the stream tracker for a watcher that starts while capture is paused (so the
    /// pre-existing clipboard contents were intentionally not probed).
    pub const fn new_paused(initial_resume_epoch: u64) -> Self {
        Self {
            needs_baseline_resync: true,
            seen_resume_epoch: initial_resume_epoch,
            last_snapshot: None,
        }
    }

    /// Processes one wake-up event from the event stream and returns `true` when the watcher
    /// should capture the live clipboard payload.
    pub fn on_stream_event<F>(
        &mut self,
        is_paused: bool,
        current_resume_epoch: u64,
        probe_snapshot: F,
    ) -> bool
    where
        F: FnOnce() -> Option<S>,
    {
        if is_paused {
            self.needs_baseline_resync = true;
            self.seen_resume_epoch = current_resume_epoch;
            self.last_snapshot = None;
            return false;
        }
        let must_resync =
            self.needs_baseline_resync || current_resume_epoch != self.seen_resume_epoch;
        self.seen_resume_epoch = current_resume_epoch;
        let next_snapshot = probe_snapshot();
        if must_resync {
            self.needs_baseline_resync = false;
            self.last_snapshot = next_snapshot;
            return false;
        }
        let changed = next_snapshot != self.last_snapshot;
        let has_content = next_snapshot.is_some();
        self.last_snapshot = next_snapshot;
        changed && has_content
    }
}

fn parse_mime_param(raw_param: &str) -> (&str, Option<&str>) {
    if let Some((k, v)) = raw_param.split_once('=') {
        let key = k.trim();
        let val = v.trim();
        let unquoted = val
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(val)
            .trim();
        (key, Some(unquoted))
    } else {
        (raw_param.trim(), None)
    }
}

fn normalize_mime_parts(raw: &str) -> (&str, Vec<(&str, Option<&str>)>) {
    let mut parts = raw.split(';').map(str::trim).filter(|s| !s.is_empty());
    let base = parts.next().unwrap_or("");
    let params = parts.map(parse_mime_param).collect();
    (base, params)
}

fn mime_param_equals(lhs: (&str, Option<&str>), rhs: (&str, Option<&str>)) -> bool {
    lhs.0.eq_ignore_ascii_case(rhs.0)
        && match (lhs.1, rhs.1) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, None) => true,
            _ => false,
        }
}

fn has_utf8_incompatible_wide_charset(params: &[(&str, Option<&str>)]) -> bool {
    params.iter().any(|&(k, v)| {
        k.eq_ignore_ascii_case("charset")
            && v.is_some_and(|cs| {
                let lower = cs.to_ascii_lowercase();
                lower.starts_with("utf-16")
                    || lower.starts_with("utf16")
                    || lower.starts_with("ucs-2")
                    || lower.starts_with("utf-32")
                    || lower.starts_with("utf32")
            })
    })
}

/// Returns `true` when `advertised` matches `expected_mime` (ASCII case-insensitive), supporting
/// RFC 2045 parameter whitespace and quoted values (e.g. `text/plain; charset = "UTF-8"` matches
/// `text/plain;charset=utf-8`), while refusing to match wide UTF-16/UTF-32 charsets against
/// UTF-8/unparameterized text targets.
pub fn mime_matches_target(advertised: &str, expected_mime: &str) -> bool {
    let (adv_base, adv_params) = normalize_mime_parts(advertised);
    let (exp_base, exp_params) = normalize_mime_parts(expected_mime);
    if adv_base.is_empty() || exp_base.is_empty() || !adv_base.eq_ignore_ascii_case(exp_base) {
        return false;
    }
    if exp_params.is_empty() {
        // Compare the MIME type prefix on bytes: an advertised base part comes from arbitrary
        // clipboard-owner strings and may be non-ASCII, so slicing `&str` at byte index 5 would
        // panic when that index lands inside a multi-byte UTF-8 character.
        let is_text_base = adv_base
            .as_bytes()
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"text/"));
        if is_text_base && has_utf8_incompatible_wide_charset(&adv_params) {
            return false;
        }
        return true;
    }
    exp_params
        .iter()
        .all(|&req| adv_params.iter().any(|&cand| mime_param_equals(cand, req)))
}

/// Returns all matching verbatim entries from `advertised` ordered by `preferred_candidates`
/// priority (preferring exact unparameterized matches before parameterized variants and preserving
/// exact server/compositor casing for X11 `XInternAtom` and Wayland `wl-paste --type`).
pub fn select_advertised_mimes_in_priority_order<'a>(
    advertised: &'a [String],
    preferred_candidates: &[&str],
) -> Vec<&'a str> {
    let mut ordered: Vec<&'a str> = Vec::new();
    for &candidate in preferred_candidates {
        let (exp_base, exp_params) = normalize_mime_parts(candidate);
        if exp_base.is_empty() {
            continue;
        }
        if exp_params.is_empty() {
            for f in advertised {
                let (adv_base, adv_params) = normalize_mime_parts(f);
                if adv_params.is_empty()
                    && adv_base.eq_ignore_ascii_case(exp_base)
                    && !ordered.contains(&f.as_str())
                {
                    ordered.push(f.as_str());
                }
            }
        }
        for f in advertised {
            if mime_matches_target(f, candidate) && !ordered.contains(&f.as_str()) {
                ordered.push(f.as_str());
            }
        }
    }
    ordered
}

/// Selects the highest-priority original advertised MIME/target string matching
/// `preferred_candidates`, preserving exact server/compositor casing and parameters for X11
/// `XInternAtom` and Wayland `wl-paste --type`.
pub fn select_advertised_mime<'a>(
    advertised: &'a [String],
    preferred_candidates: &[&str],
) -> Option<&'a str> {
    select_advertised_mimes_in_priority_order(advertised, preferred_candidates)
        .into_iter()
        .next()
}

/// Selects relevant canonical MIME categories to probe from an advertised Wayland format list.
pub fn collect_wayland_probe_mimes(formats: &[String]) -> Vec<&'static str> {
    let mut selected = Vec::with_capacity(5);
    if select_advertised_mime(formats, &["text/uri-list"]).is_some() {
        selected.push("text/uri-list");
    }
    if select_advertised_mime(
        formats,
        &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"],
    )
    .is_some()
    {
        selected.push("text/plain");
    }
    if select_advertised_mime(formats, &["text/html"]).is_some() {
        selected.push("text/html");
    }
    if select_advertised_mime(formats, &["text/rtf"]).is_some() {
        selected.push("text/rtf");
    } else if select_advertised_mime(formats, &["application/rtf"]).is_some() {
        selected.push("application/rtf");
    }
    if select_advertised_mime(formats, &["image/png"]).is_some() {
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
#[path = "image_io_tests.rs"]
mod tests;
