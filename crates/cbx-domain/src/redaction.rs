//! Pluggable layered display-time redaction contracts shared across deterministic offline
//! detectors (Layer 1) and optional out-of-process semantic guard plugins (Layer 2).

use serde::{Deserialize, Serialize};

/// Category of sensitive fragment matched for display-time preview redaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveKind {
    Secret,
    PrivateKey,
    BearerToken,
    SecretAssignment,
    Phone,
    Email,
    PaymentCard,
    NationalId,
}

impl SensitiveKind {
    /// Human-readable default badge label for this sensitive category.
    pub const fn default_label(self) -> &'static str {
        match self {
            Self::Secret => "Sensitive Secret",
            Self::PrivateKey => "Private Key",
            Self::BearerToken => "Bearer Token",
            Self::SecretAssignment => "Secret Assignment",
            Self::Phone => "Phone Number",
            Self::Email => "Email Address",
            Self::PaymentCard => "Payment Card",
            Self::NationalId => "National ID",
        }
    }

    /// Priority rank used when merging overlapping spans from multiple redaction layers.
    pub const fn merge_priority(self) -> u8 {
        match self {
            Self::PrivateKey => 8,
            Self::Secret => 7,
            Self::BearerToken => 6,
            Self::SecretAssignment => 5,
            Self::PaymentCard => 4,
            Self::NationalId => 3,
            Self::Phone => 2,
            Self::Email => 1,
        }
    }
}

/// Detection layer that produced a [`RedactionSpan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedactionLayer {
    /// Built-in zero-dependency, zero-latency deterministic and entropy rules.
    Deterministic,
    /// Optional out-of-process semantic guard plugin (e.g. local PII model cache).
    ExternalPlugin,
}

/// UTF-8 byte-bounded span describing a detected sensitive fragment within text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedactionSpan {
    pub start: usize,
    pub end: usize,
    pub kind: SensitiveKind,
    pub label: String,
    pub confidence: f32,
    pub layer: RedactionLayer,
}

/// Complete display-time redaction result retaining safe prefix/suffix cues alongside span metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewRedaction {
    pub primary_label: String,
    pub primary_kind: SensitiveKind,
    pub masked_text: String,
    pub spans: Vec<RedactionSpan>,
}

/// Detects a 4-to-6 digit verification or OTP code, either standalone or embedded in a short
/// verification message.
///
/// Defined in `cbx-domain` as the single source of truth shared by capture classification,
/// in-place text editing, OTP auto-expiry, and E2EE sync export/apply filters.
pub fn detect_otp_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 240 {
        return None;
    }

    // Pure 4..=6 ASCII digits (excluding common 4-digit calendar years 1900..=2099).
    if (4..=6).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        if trimmed.len() == 4
            && let Ok(year) = trimmed.parse::<u16>()
            && (1900..=2099).contains(&year)
        {
            return None;
        }
        return Some(trimmed.to_owned());
    }

    // Short SMS or notification snippet with an explicit OTP keyword.
    let lower = trimmed.to_ascii_lowercase();
    let has_otp_keyword = trimmed.contains("验证码")
        || trimmed.contains("动态码")
        || trimmed.contains("校验码")
        || trimmed.contains("安全码")
        || lower.contains("verification code")
        || lower.contains("verify code")
        || lower.contains("security code")
        || lower.contains("passcode")
        || lower.contains("one-time")
        || lower.contains("otp");

    if !has_otp_keyword {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let len = i - start;
            if (4..=6).contains(&len) {
                return Some(trimmed[start..i].to_owned());
            }
        } else {
            i += 1;
        }
    }

    None
}
