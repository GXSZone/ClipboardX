//! Linux X11 confidential clipboard MIME marker matching and PNG IHDR fast-path validation.

use cbx_plat_clipboard::PrivacyProbeVerdict;

/// Linux X11 clipboard MIME target names advertised by password managers to block history capture.
pub const LINUX_CONFIDENTIAL_TARGET_NAMES: &[&str] = &[
    "x-kde-passwordManagerHint",
    "application/x-keepassxc-secret",
    "application/x-bitwarden-secret",
    "application/x-copyq-secret",
    "application/x-copyq-hidden",
    "application/x-gnome-password",
    "net.antelle.keeweb",
];

/// Hard decoded pixel count ceiling (25 MP) preventing decompression bombs.
pub const MAX_IMAGE_DECODE_PIXELS: u64 = 25_000_000;
/// Hard single-axis pixel ceiling before refusing decode.
pub const MAX_IMAGE_DECODE_DIMENSION: u32 = 12_000;

const PNG_MAGIC_HEADER: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Returns `true` when `target` matches a known Linux password-manager confidentiality MIME target.
pub fn is_linux_confidential_target_name(target: &str) -> bool {
    let trimmed = target.trim();
    LINUX_CONFIDENTIAL_TARGET_NAMES
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(trimmed))
}

/// Evaluates advertised clipboard format names into a [`PrivacyProbeVerdict`].
pub fn evaluate_target_names<S: AsRef<str>>(targets: &[S]) -> PrivacyProbeVerdict {
    if targets
        .iter()
        .any(|name| is_linux_confidential_target_name(name.as_ref()))
    {
        PrivacyProbeVerdict::SkipConfidential
    } else {
        PrivacyProbeVerdict::AllowCapture
    }
}

/// Extracts `(width, height)` directly from a valid PNG IHDR chunk without decoding pixel data.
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
