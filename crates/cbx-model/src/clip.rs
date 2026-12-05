use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Strongly typed clipboard history item ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ClipItemId(pub i64);

/// Strongly typed custom collection group ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GroupId(pub i64);

/// Strongly typed account vault entry ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct VaultEntryId(pub i64);

/// 256-bit content-addressed blob digest (`BLAKE3` or `SHA-256` binary hash).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BlobHash(pub [u8; 32]);

impl BlobHash {
    /// Parses a 64-character lowercase/uppercase hex string into a [`BlobHash`].
    pub fn from_hex(hex_str: &str) -> Option<Self> {
        let trimmed = hex_str.trim();
        if trimmed.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        let bytes = trimmed.as_bytes();
        let (chunks, rem) = bytes.as_chunks::<2>();
        if !rem.is_empty() || chunks.len() != 32 {
            return None;
        }
        for (dst, pair) in out.iter_mut().zip(chunks.iter()) {
            let hi = decode_hex_nibble(pair[0])?;
            let lo = decode_hex_nibble(pair[1])?;
            *dst = (hi << 4) | lo;
        }
        Some(Self(out))
    }

    /// Formats the 32-byte digest as a 64-character lowercase hex string.
    pub fn to_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for b in self.0 {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
        out
    }
}

const fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

impl fmt::Display for ClipItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "clip:{}", self.0)
    }
}

impl fmt::Display for GroupId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "group:{}", self.0)
    }
}

impl fmt::Display for VaultEntryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "vault:{}", self.0)
    }
}

/// Primary clipboard payload category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    Text,
    RichText,
    Image,
    Files,
}

impl ClipKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::RichText => "rich_text",
            Self::Image => "image",
            Self::Files => "files",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "text" => Some(Self::Text),
            "rich_text" => Some(Self::RichText),
            "image" => Some(Self::Image),
            "files" => Some(Self::Files),
            _ => None,
        }
    }
}

/// Smart-detected content subtype assigned by `cbx-engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SmartSubtype {
    #[default]
    Plain,
    Color,
    Url,
    Json,
    Code,
    Timestamp,
    Base64,
    Jwt,
}

impl SmartSubtype {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Color => "color",
            Self::Url => "url",
            Self::Json => "json",
            Self::Code => "code",
            Self::Timestamp => "timestamp",
            Self::Base64 => "base64",
            Self::Jwt => "jwt",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "color" => Self::Color,
            "url" => Self::Url,
            "json" => Self::Json,
            "code" => Self::Code,
            "timestamp" => Self::Timestamp,
            "base64" => Self::Base64,
            "jwt" => Self::Jwt,
            _ => Self::Plain,
        }
    }

    /// Short badge label rendered inside the list icon tile.
    pub const fn badge_glyph(self, kind: ClipKind) -> &'static str {
        match kind {
            ClipKind::Image => "IMG",
            ClipKind::Files => "DIR",
            ClipKind::RichText => "RTF",
            ClipKind::Text => match self {
                Self::Plain => "TXT",
                Self::Color => "CLR",
                Self::Url => "URL",
                Self::Json => "{}",
                Self::Code => "</>",
                Self::Timestamp => "TS",
                Self::Base64 => "B64",
                Self::Jwt => "JWT",
            },
        }
    }
}

/// Unified 8-tab filter strip SSOT shared across dual-pane and slim single-column layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FilterTab {
    #[default]
    All,
    Favorites,
    Accounts,
    Text,
    Image,
    Code,
    Color,
    Files,
}

impl FilterTab {
    /// Unified authoritative 8-tab sequence (no split `ALL_SLIM` subset).
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Favorites,
        Self::Accounts,
        Self::Text,
        Self::Image,
        Self::Code,
        Self::Color,
        Self::Files,
    ];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::All => "filter.all",
            Self::Favorites => "filter.favorites",
            Self::Accounts => "filter.accounts",
            Self::Text => "filter.text",
            Self::Image => "filter.image",
            Self::Code => "filter.code",
            Self::Color => "filter.color",
            Self::Files => "filter.files",
        }
    }
}

/// Raw payload captured from the OS clipboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardPayload {
    Text {
        plain: String,
    },
    RichText {
        plain: String,
        html: Option<String>,
        rtf: Option<String>,
    },
    Image {
        png_bytes: Vec<u8>,
        width: u32,
        height: u32,
    },
    Files {
        paths: Vec<String>,
    },
}

impl ClipboardPayload {
    pub const fn kind(&self) -> ClipKind {
        match self {
            Self::Text { .. } => ClipKind::Text,
            Self::RichText { .. } => ClipKind::RichText,
            Self::Image { .. } => ClipKind::Image,
            Self::Files { .. } => ClipKind::Files,
        }
    }
}

/// Captured clipboard event with source application metadata and timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedClipboardEvent {
    pub payload: ClipboardPayload,
    pub source_app_name: Option<String>,
    pub source_app_id: Option<String>,
    pub captured_at_ms: i64,
}

/// Custom collection group; grouped items are exempt from automatic retention eviction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub color: Option<String>,
    pub sort_order: i32,
    pub created_at_ms: i64,
}

/// Relative move action for reordering independently top-pinned clipboard entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinMoveDirection {
    Up,
    Down,
    Top,
}

/// Zero-dependency semantic tags detected on clipboard text by `cbx-engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticKind {
    Cron,
    TrackingUrl,
    IpAddress,
    Cidr,
    Sql,
    Curl,
    Email,
    OtpCode,
    SensitiveCredential,
}

impl SemanticKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cron => "cron",
            Self::TrackingUrl => "tracking_url",
            Self::IpAddress => "ip_address",
            Self::Cidr => "cidr",
            Self::Sql => "sql",
            Self::Curl => "curl",
            Self::Email => "email",
            Self::OtpCode => "otp_code",
            Self::SensitiveCredential => "sensitive_credential",
        }
    }
}

/// Human-readable bilingual explanation for a validated 5-field Cron expression.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CronDescription {
    pub expression: String,
    pub zh_cn: String,
    pub en_us: String,
}

/// Detected sensitive credential metadata with masked preview and Shannon entropy score.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensitiveMatch {
    pub label: String,
    pub masked_preview: String,
    pub entropy: f64,
}

/// Structured semantic enrichment attached to inspected clipboard text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SemanticInsights {
    pub tags: Vec<SemanticKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cron: Option<CronDescription>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleaned_url: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stripped_tracking_params: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub otp_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<SensitiveMatch>,
}

impl SemanticInsights {
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
            && self.cron.is_none()
            && self.cleaned_url.is_none()
            && self.otp_code.is_none()
            && self.sensitive.is_none()
    }

    pub fn is_sensitive(&self) -> bool {
        self.sensitive.is_some() || self.tags.contains(&SemanticKind::SensitiveCredential)
    }

    pub fn is_otp(&self) -> bool {
        self.otp_code.is_some() || self.tags.contains(&SemanticKind::OtpCode)
    }
}

/// Ultra-compact hot-list row projection shared between `HotIndex` and GPUI virtualized rows.
///
/// Strictly omits `full_text`, `payload_inline`, `ocr_text`, and `meta_json` so rendering
/// 5,000 rows performs zero JSON parsing and holds minimal resident RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipRowMeta {
    pub id: ClipItemId,
    pub kind: ClipKind,
    pub subtype: SmartSubtype,
    pub detected_lang: Option<Arc<str>>,
    /// Sanitized single-line display title (`<= 96` chars).
    pub title: Arc<str>,
    /// Pre-formatted subtitle (source app / dimensions / size / alias).
    pub subtitle: Arc<str>,
    /// Pre-computed masked title when `is_sensitive == true`, avoiding per-frame JSON parsing.
    pub masked_title: Option<Arc<str>>,
    pub alias: Option<Arc<str>>,
    pub group_id: Option<GroupId>,
    pub pin_order: Option<i64>,
    pub is_favorite: bool,
    pub has_ocr: bool,
    pub is_sensitive: bool,
    pub is_otp: bool,
    pub byte_size: u64,
    pub thumb_hash: Option<BlobHash>,
    pub match_snippet: Option<Arc<str>>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl ClipRowMeta {
    /// Returns whether this item is pinned to the top slot list (independent of favorites).
    pub const fn is_top_pinned(&self) -> bool {
        self.pin_order.is_some()
    }

    /// Returns whether this item must be preserved during "Clear History (Keep Favorites & Accounts)".
    pub const fn is_protected_from_quick_clear(&self) -> bool {
        self.is_favorite || self.is_sensitive || self.pin_order.is_some()
    }
}

/// Cold detail payload loaded asynchronously on demand when an item is selected, edited, or pasted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColdClipDetail {
    pub id: ClipItemId,
    pub content_hash: BlobHash,
    pub full_text: Arc<str>,
    pub ocr_text: Arc<str>,
    pub payload_inline: Option<Arc<str>>,
    pub blob_ref: Option<Arc<str>>,
    pub thumb_ref: Option<Arc<str>>,
    pub meta_json: Arc<str>,
    pub use_count: u32,
}

impl ColdClipDetail {
    /// Conservative heap memory estimate used by `BoundedPreviewLru` byte-budget enforcement.
    pub fn estimated_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.full_text.len()
            + self.ocr_text.len()
            + self.payload_inline.as_ref().map_or(0, |s| s.len())
            + self.blob_ref.as_ref().map_or(0, |s| s.len())
            + self.thumb_ref.as_ref().map_or(0, |s| s.len())
            + self.meta_json.len()
    }
}

/// Password-free vault row projection held in memory for list rendering and search.
///
/// Intentionally omits the `password` column at the type level so plaintext secrets
/// never linger in UI row vectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRowMeta {
    pub id: VaultEntryId,
    pub title: Arc<str>,
    pub username: Arc<str>,
    pub note: Arc<str>,
    pub auto_submit: bool,
    pub updated_at_ms: i64,
}

/// Ephemeral decrypted vault secret loaded on demand for autofill, reveal, or editing.
///
/// Automatically zeroizes sensitive strings on drop and redacts them from `Debug` output.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct VaultSecretDetail {
    #[zeroize(skip)]
    pub id: VaultEntryId,
    pub title: String,
    pub username: String,
    pub password: Zeroizing<String>,
    pub note: String,
    #[zeroize(skip)]
    pub auto_submit: bool,
    #[zeroize(skip)]
    pub updated_at_ms: i64,
}

impl fmt::Debug for VaultSecretDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultSecretDetail")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("auto_submit", &self.auto_submit)
            .field("updated_at_ms", &self.updated_at_ms)
            .finish()
    }
}

/// Input draft for creating or updating a vault entry.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct VaultEntryDraft {
    pub title: String,
    pub username: String,
    pub password: Zeroizing<String>,
    pub note: String,
    #[zeroize(skip)]
    pub auto_submit: bool,
}

impl fmt::Debug for VaultEntryDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultEntryDraft")
            .field("title", &self.title)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("auto_submit", &self.auto_submit)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_hash_hex_roundtrip_and_rejection() {
        let hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let parsed = BlobHash::from_hex(hex);
        assert!(parsed.is_some());
        if let Some(h) = parsed {
            assert_eq!(h.to_hex(), hex);
        }
        assert!(BlobHash::from_hex("short").is_none());
        assert!(BlobHash::from_hex(&"zz".repeat(32)).is_none());
    }

    #[test]
    fn filter_tabs_are_unified_eight_items() {
        assert_eq!(FilterTab::ALL.len(), 8);
        assert_eq!(FilterTab::ALL[0], FilterTab::All);
        assert_eq!(FilterTab::ALL[1], FilterTab::Favorites);
        assert_eq!(FilterTab::ALL[2], FilterTab::Accounts);
    }

    #[test]
    fn vault_secret_debug_never_leaks_plaintext_password() {
        let secret = VaultSecretDetail {
            id: VaultEntryId(1),
            title: "GitHub".to_owned(),
            username: "octocat".to_owned(),
            password: Zeroizing::new("SuperSecretP@ss!".to_owned()),
            note: String::new(),
            auto_submit: true,
            updated_at_ms: 1_700_000_000_000,
        };
        let dbg = format!("{secret:?}");
        assert!(!dbg.contains("SuperSecretP@ss!"));
        assert!(dbg.contains("<redacted>"));
    }
}
