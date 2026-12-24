//! Deterministic offline `O(1)` streaming content subtype classification (`4 KiB` prefix window),
//! CSS color normalization, programming language detection, Base64 verification, and data-image
//! URI extraction.

use cbx_domain::{SemanticInsights, SemanticKind, SmartSubtype};

use crate::semantic::{analyze_semantics, clean_url_tracking};

/// Maximum UTF-8 prefix byte window inspected for `O(1)` constant-time classification on
/// arbitrarily large (e.g. `20 MB+`) clipboard text payloads.
pub const INSPECT_PREFIX_WINDOW_BYTES: usize = 4 * 1024;
const INSPECT_JSON_TAIL_WINDOW_BYTES: usize = 256;

/// Output of lightweight deterministic content inspection.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectionResult {
    pub subtype: SmartSubtype,
    pub detected_lang: Option<String>,
    pub color_hex: Option<String>,
    pub insights: SemanticInsights,
}

/// Inspects plain text offline in bounded `O(1)` time (`<= 4 KiB` prefix + `<= 256 B` suffix)
/// without heavy parser dependencies or full-buffer scans on multi-megabyte payloads.
pub fn inspect_text(raw: &str) -> InspectionResult {
    if raw.len() <= INSPECT_PREFIX_WINDOW_BYTES {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return plain_default();
        }
        return classify_window(trimmed, trimmed, false);
    }

    // Stream past leading whitespace within a bounded window so even a 20 MB whitespace-only
    // payload finishes in O(1) microseconds.
    let leading_scan_cap = align_char_boundary_down(raw, INSPECT_PREFIX_WINDOW_BYTES);
    let leading_slice = &raw[..leading_scan_cap];
    let Some((rel_non_ws, _)) = leading_slice
        .char_indices()
        .find(|&(_, ch)| !ch.is_whitespace())
    else {
        return plain_default();
    };

    let start = rel_non_ws;
    let raw_end = (start + INSPECT_PREFIX_WINDOW_BYTES).min(raw.len());
    let end = align_char_boundary_down(raw, raw_end);
    let prefix = &raw[start..end];

    if end >= raw.len() {
        let trimmed = prefix.trim_end();
        if trimmed.is_empty() {
            return plain_default();
        }
        return classify_window(trimmed, trimmed, false);
    }

    let tail_slice = bounded_non_ws_tail(raw);
    classify_window(prefix, tail_slice, true)
}

const fn plain_default() -> InspectionResult {
    InspectionResult {
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        color_hex: None,
        insights: SemanticInsights {
            tags: Vec::new(),
            cron: None,
            cleaned_url: None,
            stripped_tracking_params: Vec::new(),
            otp_code: None,
            sensitive: None,
        },
    }
}

fn align_char_boundary_down(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn align_char_boundary_up(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Extracts a bounded trailing slice (up to `256` non-whitespace suffix bytes, allowing up to
/// `4 KiB` of trailing whitespace) in strict `O(1)` time.
fn bounded_non_ws_tail(raw: &str) -> &str {
    let fast_start = align_char_boundary_up(
        raw,
        raw.len().saturating_sub(INSPECT_JSON_TAIL_WINDOW_BYTES),
    );
    let fast_trimmed = raw[fast_start..].trim_end();
    if !fast_trimmed.is_empty() {
        return fast_trimmed;
    }
    let wide_start =
        align_char_boundary_up(raw, raw.len().saturating_sub(INSPECT_PREFIX_WINDOW_BYTES));
    raw[wide_start..].trim_end()
}

fn classify_window(window: &str, tail_trimmed: &str, is_truncated: bool) -> InspectionResult {
    let mut insights = analyze_semantics(window);
    if is_truncated {
        // Retain prefix-valid semantic signals (SQL, curl, high-entropy credentials) while
        // discarding whole-string-only tags that could false-trigger on a truncated boundary.
        insights.tags.retain(|tag| {
            matches!(
                tag,
                SemanticKind::Sql | SemanticKind::Curl | SemanticKind::SensitiveCredential
            )
        });
        insights.cron = None;
        insights.cleaned_url = None;
        insights.stripped_tracking_params.clear();
        insights.otp_code = None;
    }

    if !is_truncated {
        if let Some(hex) = parse_hex_color_normalized(window) {
            return InspectionResult {
                subtype: SmartSubtype::Color,
                detected_lang: None,
                color_hex: Some(hex),
                insights,
            };
        }

        if is_jwt(window) {
            return InspectionResult {
                subtype: SmartSubtype::Jwt,
                detected_lang: Some("json".to_owned()),
                color_hex: None,
                insights,
            };
        }

        if is_unix_timestamp(window) {
            return InspectionResult {
                subtype: SmartSubtype::Timestamp,
                detected_lang: None,
                color_hex: None,
                insights,
            };
        }

        if is_url(window) {
            return InspectionResult {
                subtype: SmartSubtype::Url,
                detected_lang: None,
                color_hex: None,
                insights,
            };
        }
    }

    if is_json_window(window, tail_trimmed, is_truncated) {
        return InspectionResult {
            subtype: SmartSubtype::Json,
            detected_lang: Some("json".to_owned()),
            color_hex: None,
            insights,
        };
    }

    if let Some(lang) = detect_code_language(window, tail_trimmed, is_truncated) {
        return InspectionResult {
            subtype: SmartSubtype::Code,
            detected_lang: Some(lang.to_owned()),
            color_hex: None,
            insights,
        };
    }

    if is_base64_window(window, tail_trimmed, is_truncated) {
        return InspectionResult {
            subtype: SmartSubtype::Base64,
            detected_lang: None,
            color_hex: None,
            insights,
        };
    }

    InspectionResult {
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        color_hex: None,
        insights,
    }
}

/// Parses `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`,
/// `hsl(...)`, `hsla(...)`, or `oklch(...)` CSS color values into normalized `#RRGGBB`.
pub fn parse_hex_color_normalized(s: &str) -> Option<String> {
    let trimmed = s.trim().trim_end_matches(';').trim();
    if trimmed.contains('\n') || trimmed.len() > 64 {
        return None;
    }

    if let Some(hex) = trimmed.strip_prefix('#')
        && matches!(hex.len(), 3 | 4 | 6 | 8)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        if hex.len() == 3 || hex.len() == 4 {
            let mut chars = hex.chars();
            let r = chars.next()?;
            let g = chars.next()?;
            let b = chars.next()?;
            return Some(format!("#{r}{r}{g}{g}{b}{b}").to_uppercase());
        }
        return Some(format!("#{}", &hex[..6]).to_uppercase());
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        && let Some(inner) = inner.strip_suffix(')')
    {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 3 {
            let r = parse_rgb_channel(parts[0])?;
            let g = parse_rgb_channel(parts[1])?;
            let b = parse_rgb_channel(parts[2])?;
            return Some(format!("#{r:02X}{g:02X}{b:02X}"));
        }
    }

    if let Some(inner) = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
        && let Some(inner) = inner.strip_suffix(')')
    {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 3 {
            let h = parse_hue_degrees(parts[0])?;
            let s_pct = parts[1].strip_suffix('%')?.parse::<f64>().ok()?;
            let l_pct = parts[2].strip_suffix('%')?.parse::<f64>().ok()?;
            if !(0.0..=100.0).contains(&s_pct) || !(0.0..=100.0).contains(&l_pct) {
                return None;
            }
            let (r, g, b) = hsl_to_srgb(h, s_pct / 100.0, l_pct / 100.0);
            return Some(format!("#{r:02X}{g:02X}{b:02X}"));
        }
    }

    if let Some(inner) = lower.strip_prefix("oklch(")
        && let Some(inner) = inner.strip_suffix(')')
    {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 3 {
            let ok_l = if let Some(pct) = parts[0].strip_suffix('%') {
                pct.parse::<f64>().ok()? / 100.0
            } else {
                parts[0].parse::<f64>().ok()?
            };
            let ok_c = parts[1].parse::<f64>().ok()?;
            let ok_h = parse_hue_degrees(parts[2])?;
            if !(0.0..=1.0).contains(&ok_l) || !(0.0..=0.5).contains(&ok_c) {
                return None;
            }
            let (r, g, b) = oklch_to_srgb(ok_l, ok_c, ok_h);
            return Some(format!("#{r:02X}{g:02X}{b:02X}"));
        }
    }

    None
}

fn parse_rgb_channel(raw: &str) -> Option<u8> {
    if let Some(pct) = raw.strip_suffix('%') {
        let v = pct.parse::<f64>().ok()?;
        if !(0.0..=100.0).contains(&v) {
            return None;
        }
        Some(((v / 100.0) * 255.0).round() as u8)
    } else {
        raw.parse::<u8>().ok()
    }
}

fn parse_hue_degrees(raw: &str) -> Option<f64> {
    let deg = if let Some(d) = raw.strip_suffix("deg") {
        d.parse::<f64>().ok()?
    } else if let Some(turn) = raw.strip_suffix("turn") {
        turn.parse::<f64>().ok()? * 360.0
    } else if let Some(rad) = raw.strip_suffix("rad") {
        rad.parse::<f64>().ok()?.to_degrees()
    } else {
        raw.parse::<f64>().ok()?
    };
    if !deg.is_finite() {
        return None;
    }
    Some(deg.rem_euclid(360.0))
}

fn hsl_to_srgb(h_deg: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let h_prime = h_deg / 60.0;
    let x = c * (1.0 - (h_prime.rem_euclid(2.0) - 1.0).abs());
    let (r1, g1, b1) = if h_prime < 1.0 {
        (c, x, 0.0)
    } else if h_prime < 2.0 {
        (x, c, 0.0)
    } else if h_prime < 3.0 {
        (0.0, c, x)
    } else if h_prime < 4.0 {
        (0.0, x, c)
    } else if h_prime < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = l - c / 2.0;
    (
        ((r1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn oklch_to_srgb(ok_l: f64, ok_c: f64, ok_h_deg: f64) -> (u8, u8, u8) {
    let rad = ok_h_deg.to_radians();
    let a = ok_c * rad.cos();
    let b = ok_c * rad.sin();

    let l_ = ok_l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = ok_l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = ok_l - 0.0894841775 * a - 1.2914855480 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let lr = 4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3;
    let lg = -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3;
    let lb = -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3;

    let gamma = |u: f64| {
        let clamped = u.clamp(0.0, 1.0);
        let enc = if clamped <= 0.0031308 {
            12.92 * clamped
        } else {
            1.055 * clamped.powf(1.0 / 2.4) - 0.055
        };
        (enc.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    (gamma(lr), gamma(lg), gamma(lb))
}

fn is_jwt(s: &str) -> bool {
    if s.contains(char::is_whitespace) || s.len() < 24 {
        return false;
    }
    let mut parts = s.split('.');
    let Some(h) = parts.next() else {
        return false;
    };
    let Some(p) = parts.next() else {
        return false;
    };
    let Some(sig) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    h.starts_with("eyJ")
        && p.starts_with("eyJ")
        && !sig.is_empty()
        && [h, p, sig].into_iter().all(|seg| {
            seg.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

fn is_unix_timestamp(s: &str) -> bool {
    if !(s.len() == 10 || s.len() == 13) || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(val) = s.parse::<i64>() else {
        return false;
    };
    if s.len() == 10 {
        (1_000_000_000..=4_102_444_800).contains(&val)
    } else {
        (1_000_000_000_000..=4_102_444_800_000).contains(&val)
    }
}

fn is_url(s: &str) -> bool {
    if s.contains(char::is_whitespace) || s.len() > 4096 {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")) && s.len() > 10
}

fn is_json_window(window: &str, tail_trimmed: &str, is_truncated: bool) -> bool {
    if !is_truncated {
        return ((window.starts_with('{') && window.ends_with('}'))
            || (window.starts_with('[') && window.ends_with(']')))
            && serde_json::from_str::<serde_json::Value>(window).is_ok();
    }

    let matches_closing = (window.starts_with('{') && tail_trimmed.ends_with('}'))
        || (window.starts_with('[') && tail_trimmed.ends_with(']'));
    matches_closing && is_valid_json_prefix(window)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonPrefixExpect {
    Value,
    KeyOrObjectEnd,
    ObjectKey,
    Colon,
    CommaOrEnd,
}

/// Validates in `O(1)` over at most `4 KiB` that `prefix` strictly follows RFC 8259 JSON token
/// grammar up to the truncation boundary without allocating AST nodes or scanning the full payload.
fn is_valid_json_prefix(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut stack: Vec<u8> = Vec::with_capacity(32);
    let mut state = JsonPrefixExpect::Value;

    while i < len {
        while i < len && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        if i >= len {
            return !stack.is_empty();
        }

        let b = bytes[i];
        match state {
            JsonPrefixExpect::KeyOrObjectEnd => {
                if b == b'}' {
                    if stack.pop() != Some(b'{') {
                        return false;
                    }
                    i += 1;
                    state = JsonPrefixExpect::CommaOrEnd;
                } else if b == b'"' {
                    match consume_json_string_prefix(bytes, i) {
                        JsonTokenStep::Complete(next_i) => {
                            i = next_i;
                            state = JsonPrefixExpect::Colon;
                        }
                        JsonTokenStep::TruncatedAtEnd => return true,
                        JsonTokenStep::Invalid => return false,
                    }
                } else {
                    return false;
                }
            }
            JsonPrefixExpect::ObjectKey => {
                if b != b'"' {
                    return false;
                }
                match consume_json_string_prefix(bytes, i) {
                    JsonTokenStep::Complete(next_i) => {
                        i = next_i;
                        state = JsonPrefixExpect::Colon;
                    }
                    JsonTokenStep::TruncatedAtEnd => return true,
                    JsonTokenStep::Invalid => return false,
                }
            }
            JsonPrefixExpect::Colon => {
                if b != b':' {
                    return false;
                }
                i += 1;
                state = JsonPrefixExpect::Value;
            }
            JsonPrefixExpect::Value => match b {
                b'{' => {
                    stack.push(b'{');
                    i += 1;
                    state = JsonPrefixExpect::KeyOrObjectEnd;
                }
                b'[' => {
                    stack.push(b'[');
                    i += 1;
                    state = JsonPrefixExpect::Value;
                }
                b']' if stack.last() == Some(&b'[') => {
                    let _ = stack.pop();
                    i += 1;
                    state = JsonPrefixExpect::CommaOrEnd;
                }
                b'"' => match consume_json_string_prefix(bytes, i) {
                    JsonTokenStep::Complete(next_i) => {
                        i = next_i;
                        state = JsonPrefixExpect::CommaOrEnd;
                    }
                    JsonTokenStep::TruncatedAtEnd => return true,
                    JsonTokenStep::Invalid => return false,
                },
                b'-' | b'0'..=b'9' => match consume_json_number_prefix(bytes, i) {
                    JsonTokenStep::Complete(next_i) => {
                        i = next_i;
                        state = JsonPrefixExpect::CommaOrEnd;
                    }
                    JsonTokenStep::TruncatedAtEnd => return true,
                    JsonTokenStep::Invalid => return false,
                },
                b't' => match consume_json_keyword_prefix(bytes, i, b"true") {
                    JsonTokenStep::Complete(next_i) => {
                        i = next_i;
                        state = JsonPrefixExpect::CommaOrEnd;
                    }
                    JsonTokenStep::TruncatedAtEnd => return true,
                    JsonTokenStep::Invalid => return false,
                },
                b'f' => match consume_json_keyword_prefix(bytes, i, b"false") {
                    JsonTokenStep::Complete(next_i) => {
                        i = next_i;
                        state = JsonPrefixExpect::CommaOrEnd;
                    }
                    JsonTokenStep::TruncatedAtEnd => return true,
                    JsonTokenStep::Invalid => return false,
                },
                b'n' => match consume_json_keyword_prefix(bytes, i, b"null") {
                    JsonTokenStep::Complete(next_i) => {
                        i = next_i;
                        state = JsonPrefixExpect::CommaOrEnd;
                    }
                    JsonTokenStep::TruncatedAtEnd => return true,
                    JsonTokenStep::Invalid => return false,
                },
                _ => return false,
            },
            JsonPrefixExpect::CommaOrEnd => {
                let Some(&top) = stack.last() else {
                    // Root container already closed before the 4 KiB window ended on a truncated
                    // payload, which means trailing non-whitespace data exists outside root JSON.
                    return false;
                };
                if b == b',' {
                    i += 1;
                    state = if top == b'{' {
                        JsonPrefixExpect::ObjectKey
                    } else {
                        JsonPrefixExpect::Value
                    };
                } else if (top == b'{' && b == b'}') || (top == b'[' && b == b']') {
                    let _ = stack.pop();
                    i += 1;
                    state = JsonPrefixExpect::CommaOrEnd;
                } else {
                    return false;
                }
            }
        }
    }

    !stack.is_empty()
}

enum JsonTokenStep {
    Complete(usize),
    TruncatedAtEnd,
    Invalid,
}

fn consume_json_string_prefix(bytes: &[u8], start: usize) -> JsonTokenStep {
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return JsonTokenStep::Complete(i + 1);
        }
        if b < 0x20 {
            return JsonTokenStep::Invalid;
        }
        if b == b'\\' {
            i += 1;
            if i >= bytes.len() {
                return JsonTokenStep::TruncatedAtEnd;
            }
            match bytes[i] {
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => i += 1,
                b'u' => {
                    i += 1;
                    for _ in 0..4 {
                        if i >= bytes.len() {
                            return JsonTokenStep::TruncatedAtEnd;
                        }
                        if !bytes[i].is_ascii_hexdigit() {
                            return JsonTokenStep::Invalid;
                        }
                        i += 1;
                    }
                }
                _ => return JsonTokenStep::Invalid,
            }
        } else {
            i += 1;
        }
    }
    JsonTokenStep::TruncatedAtEnd
}

fn consume_json_keyword_prefix(bytes: &[u8], start: usize, kw: &[u8]) -> JsonTokenStep {
    let rem = &bytes[start..];
    if rem.len() < kw.len() {
        if kw.starts_with(rem) {
            JsonTokenStep::TruncatedAtEnd
        } else {
            JsonTokenStep::Invalid
        }
    } else if rem.starts_with(kw) {
        JsonTokenStep::Complete(start + kw.len())
    } else {
        JsonTokenStep::Invalid
    }
}

fn consume_json_number_prefix(bytes: &[u8], start: usize) -> JsonTokenStep {
    let mut i = start;
    if bytes[i] == b'-' {
        i += 1;
        if i >= bytes.len() {
            return JsonTokenStep::TruncatedAtEnd;
        }
    }
    if i >= bytes.len() || !bytes[i].is_ascii_digit() {
        return JsonTokenStep::Invalid;
    }
    if bytes[i] == b'0' {
        i += 1;
    } else {
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        if i >= bytes.len() {
            return JsonTokenStep::TruncatedAtEnd;
        }
        if !bytes[i].is_ascii_digit() {
            return JsonTokenStep::Invalid;
        }
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i >= bytes.len() {
            return JsonTokenStep::TruncatedAtEnd;
        }
        if matches!(bytes[i], b'+' | b'-') {
            i += 1;
            if i >= bytes.len() {
                return JsonTokenStep::TruncatedAtEnd;
            }
        }
        if !bytes[i].is_ascii_digit() {
            return JsonTokenStep::Invalid;
        }
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i >= bytes.len() {
        JsonTokenStep::TruncatedAtEnd
    } else {
        JsonTokenStep::Complete(i)
    }
}

fn detect_code_language(s: &str, tail_trimmed: &str, is_truncated: bool) -> Option<&'static str> {
    let lines = s.lines().count();
    let lower = s.to_ascii_lowercase();

    // SQL (case-insensitive).
    if (lower.starts_with("select ") && lower.contains(" from "))
        || lower.starts_with("insert into ")
        || (lower.starts_with("update ") && lower.contains(" set "))
        || lower.starts_with("create table ")
        || lower.starts_with("alter table ")
        || lower.starts_with("delete from ")
    {
        return Some("sql");
    }

    // Shell and CLI invocations.
    if s.starts_with("#!/")
        || s.starts_with("cargo ")
        || s.starts_with("git ")
        || s.starts_with("docker ")
        || s.starts_with("kubectl ")
        || s.starts_with("npm ")
        || s.starts_with("pnpm ")
        || s.starts_with("curl ")
    {
        return Some("shell");
    }

    // HTML and XML.
    let closes_angle = if is_truncated {
        tail_trimmed.ends_with('>')
    } else {
        s.ends_with('>')
    };
    if lower.starts_with("<!doctype html")
        || lower.starts_with("<html")
        || lower.starts_with("<?xml")
        || (s.starts_with('<') && closes_angle && s.contains("</"))
    {
        return Some("html");
    }

    // Rust.
    if (s.contains("fn ") && (s.contains("->") || s.contains("let ") || s.contains("pub ")))
        || s.contains("impl ")
        || s.starts_with("use std::")
        || s.starts_with("#[derive(")
    {
        return Some("rust");
    }

    // Go.
    if s.starts_with("package ")
        || (s.contains("func ") && (s.contains(":=") || s.contains("fmt.")))
    {
        return Some("go");
    }

    // C and C++.
    if s.contains("#include <")
        || s.contains("#include \"")
        || s.contains("std::")
        || s.contains("int main(")
    {
        return Some("cpp");
    }

    // Java and C#.
    if s.contains("public class ")
        || s.contains("private class ")
        || s.contains("public static void main")
        || (s.starts_with("namespace ") && s.contains('{'))
    {
        return Some("java");
    }

    // Python.
    if (s.contains("def ") && s.contains(':'))
        || (s.starts_with("from ") && s.contains(" import "))
        || s.contains("if __name__ ==")
    {
        return Some("python");
    }

    // TypeScript and JavaScript.
    if s.contains("function ")
        || s.contains("const ")
        || s.contains("export interface ")
        || s.contains("export type ")
        || (lines >= 2 && s.contains("=>") && (s.contains('{') || s.contains(';')))
        || (s.starts_with("import ") && (s.contains(" from ") || s.contains(';')))
    {
        return Some("typescript");
    }

    // CSS.
    if lines >= 2
        && s.contains('{')
        && (s.contains('}') || is_truncated)
        && (lower.contains("display:")
            || lower.contains("background:")
            || lower.contains("color:")
            || lower.contains("padding:")
            || lower.contains("margin:")
            || lower.contains("border-radius:"))
    {
        return Some("css");
    }

    // TOML and INI.
    if lines >= 2
        && s.lines().any(|l| {
            let t = l.trim();
            t.starts_with('[') && t.ends_with(']') && t.len() >= 3 && !t.contains(' ')
        })
        && s.lines().any(|l| l.contains(" = "))
    {
        return Some("toml");
    }

    None
}

fn is_base64_window(window: &str, tail_trimmed: &str, is_truncated: bool) -> bool {
    if let Some((_, payload)) = parse_data_image_uri(window) {
        return !payload.is_empty();
    }
    if !is_truncated {
        return is_base64_candidate(window);
    }
    if window.contains(char::is_whitespace) || tail_trimmed.contains(char::is_whitespace) {
        return false;
    }
    if !window
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return false;
    }
    is_base64_sample_valid(&window[..(window.len().min(512) & !3)], false)
}

fn is_base64_candidate(s: &str) -> bool {
    if let Some((_, payload)) = parse_data_image_uri(s) {
        return !payload.is_empty();
    }
    if s.len() < 20 || !s.len().is_multiple_of(4) || s.contains(char::is_whitespace) {
        return false;
    }
    let stripped = s.trim_end_matches('=');
    let pad_len = s.len() - stripped.len();
    if pad_len > 2 || stripped.is_empty() {
        return false;
    }
    if !stripped
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return false;
    }

    // Reject pure hexadecimal digests and UUIDs (MD5=32, SHA1=40, SHA256=64, SHA512=128) when unpadded.
    if pad_len == 0 && stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }

    // Unpadded alphanumeric identifiers without '+' or '/' must mix upper, lower, and digits.
    let has_b64_punct = stripped.bytes().any(|b| b == b'+' || b == b'/');
    if pad_len == 0 && !has_b64_punct {
        let has_upper = stripped.bytes().any(|b| b.is_ascii_uppercase());
        let has_lower = stripped.bytes().any(|b| b.is_ascii_lowercase());
        let has_digit = stripped.bytes().any(|b| b.is_ascii_digit());
        if !(has_upper && has_lower && has_digit) {
            return false;
        }
    }

    let sample_len = s.len().min(512) & !3;
    is_base64_sample_valid(&s[..sample_len], pad_len > 0)
}

fn is_base64_sample_valid(sample: &str, has_padding: bool) -> bool {
    if !has_padding && sample.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Some(decoded) = decode_standard_b64(sample) else {
        return false;
    };
    if decoded.len() < 8 {
        return false;
    }
    if has_known_binary_magic(&decoded) {
        return true;
    }
    if let Ok(text) = std::str::from_utf8(&decoded) {
        let total = text.chars().count().max(1);
        let printable = text
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
            .count();
        return printable * 10 >= total * 9;
    }
    false
}

fn decode_standard_b64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn has_known_binary_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG")
        || bytes.starts_with(b"\xFF\xD8\xFF")
        || bytes.starts_with(b"GIF8")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"%PDF")
        || bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"\x1F\x8B")
}

/// Extracts `(mime_subtype, base64_body)` from a `data:image/...;base64,...` URI if valid.
pub fn parse_data_image_uri(s: &str) -> Option<(&str, &str)> {
    let rest = s.strip_prefix("data:image/")?;
    let (mime_sub, payload) = rest.split_once(";base64,")?;
    if matches!(mime_sub, "png" | "jpeg" | "jpg" | "webp" | "gif") && !payload.is_empty() {
        Some((mime_sub, payload))
    } else {
        None
    }
}

/// Strips common tracking query parameters (`utm_*`, `fbclid`, `gclid`, `spm`, `ref`, `igsh`, etc.) from a URL.
pub fn strip_tracking_params(raw_url: &str) -> String {
    match clean_url_tracking(raw_url) {
        Some((cleaned, _)) => cleaned,
        None => raw_url.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_smart_subtypes_and_modern_css_colors() {
        assert_eq!(inspect_text("#3b82f6").subtype, SmartSubtype::Color);
        assert_eq!(
            inspect_text("#3b82f6").color_hex.as_deref(),
            Some("#3B82F6")
        );
        assert_eq!(
            inspect_text("rgb(59, 130, 246)").color_hex.as_deref(),
            Some("#3B82F6")
        );
        assert_eq!(
            inspect_text("hsl(217, 91%, 60%)").subtype,
            SmartSubtype::Color
        );
        assert_eq!(
            inspect_text("oklch(0.623 0.188 259.8)").subtype,
            SmartSubtype::Color
        );
        assert_eq!(
            inspect_text("https://clipboardx.dev/docs?a=1").subtype,
            SmartSubtype::Url
        );
        assert_eq!(inspect_text("{\"ok\":true}").subtype, SmartSubtype::Json);
        assert_eq!(
            inspect_text("1763831400000").subtype,
            SmartSubtype::Timestamp
        );
        assert_eq!(
            inspect_text("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.sig_abc").subtype,
            SmartSubtype::Jwt
        );
        assert_eq!(
            inspect_text("fn main() { let x = 1; }").subtype,
            SmartSubtype::Code
        );
        assert_eq!(
            inspect_text("select id, name from users where active = 1")
                .detected_lang
                .as_deref(),
            Some("sql")
        );
        assert_eq!(
            inspect_text("[package]\nname = \"clipboardx\"")
                .detected_lang
                .as_deref(),
            Some("toml")
        );
    }

    #[test]
    fn rejects_hex_hashes_and_identifiers_while_accepting_real_base64() {
        assert_eq!(
            inspect_text("d41d8cd98f00b204e9800998ecf8427e").subtype,
            SmartSubtype::Plain
        );
        assert_eq!(
            inspect_text("da39a3ee5e6b4b0d3255bfef95601890afd80709").subtype,
            SmartSubtype::Plain
        );
        assert_eq!(
            inspect_text("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
                .subtype,
            SmartSubtype::Plain
        );
        assert_eq!(
            inspect_text("ClipboardManagerConfigurationController").subtype,
            SmartSubtype::Plain
        );

        assert_eq!(
            inspect_text("Q2xpcGJvYXJkWCBvZmZsaW5lIGVuY3J5cHRlZCBoaXN0b3J5").subtype,
            SmartSubtype::Base64
        );
    }

    #[test]
    fn streaming_4kib_prefix_classifier_detects_20mb_json_and_20mb_rust_in_constant_time() {
        // 1. Construct a >20 MB JSON array payload with leading/trailing whitespace and multibyte UTF-8.
        let entry = "{\"id\":1024,\"title\":\"剪贴板流式分析\",\"active\":true,\"score\":99.5},\n";
        let repeat_count = (20 * 1024 * 1024) / entry.len() + 16;
        let mut huge_json = String::with_capacity(21 * 1024 * 1024);
        huge_json.push_str("  \n\t[\n");
        for _ in 0..repeat_count {
            huge_json.push_str(entry);
        }
        huge_json.push_str("{\"id\":9999,\"done\":true}]\n  ");
        assert!(huge_json.len() > 20 * 1024 * 1024);

        let json_res = inspect_text(&huge_json);
        assert_eq!(json_res.subtype, SmartSubtype::Json);
        assert_eq!(json_res.detected_lang.as_deref(), Some("json"));

        // An unclosed 20 MB JSON stream (missing trailing `]`) must NOT be misclassified as valid JSON.
        let unclosed_json = &huge_json[..huge_json.len() - 10];
        assert_ne!(inspect_text(unclosed_json).subtype, SmartSubtype::Json);

        // 2. Construct a >20 MB Rust source file payload.
        let rust_chunk = "pub fn process_record(input: &str) -> usize {\n    let count = input.len();\n    count + 1\n}\n\n";
        let rust_repeats = (20 * 1024 * 1024) / rust_chunk.len() + 16;
        let huge_rust = rust_chunk.repeat(rust_repeats);
        assert!(huge_rust.len() > 20 * 1024 * 1024);

        let rust_res = inspect_text(&huge_rust);
        assert_eq!(rust_res.subtype, SmartSubtype::Code);
        assert_eq!(rust_res.detected_lang.as_deref(), Some("rust"));

        // 3. Brace-wrapped C/Rust block >4 KiB must NOT false-trigger the JSON prefix validator.
        let fake_brace_code = format!("{{\n{huge_rust}\n}}");
        assert_ne!(inspect_text(&fake_brace_code).subtype, SmartSubtype::Json);
    }
}
