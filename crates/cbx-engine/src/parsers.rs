//! Pure, zero-UI-dependency domain parsers and formatters shared across presentation layers:
//! - Color space conversion (HEX, RGB, HSL, OKLCH) and WCAG 2.1 contrast ratios
//! - URL scheme, host, and query parameter decomposition
//! - Unix timestamp formatting (UTC and caller-supplied local UTC offset)
//! - Offline JWT segment decoding and expiration inspection
//! - Base64 and Base64URL byte and UTF-8 decoding
//! - Lightweight deterministic lexical tokenizer for code and JSON snippets

use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::RgbHex;

/// Converted color representations and WCAG 2.1 contrast ratios against white and black.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorFormats {
    pub hex: String,
    pub rgb: String,
    pub hsl: String,
    pub oklch: String,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub vs_white: f64,
    pub vs_black: f64,
}

/// Computes HEX, RGB, HSL, OKLCH (Bjorn Ottosson matrix), and WCAG contrast ratios
/// from a `#RRGGBB` string, falling back cleanly to `#3B82F6` on malformed inputs.
pub fn compute_color_formats(hex: &str) -> ColorFormats {
    let cleaned = hex.trim().strip_prefix('#').unwrap_or("3B82F6");
    let padded = if cleaned.len() >= 6 {
        &cleaned[..6]
    } else {
        "3B82F6"
    };
    let val = u32::from_str_radix(padded, 16).unwrap_or(0x3B82F6);
    let rgb_hex = RgbHex(val);
    let r = rgb_hex.r_u8();
    let g = rgb_hex.g_u8();
    let b = rgb_hex.b_u8();

    let rf = f64::from(r) / 255.0;
    let gf = f64::from(g) / 255.0;
    let bf = f64::from(b) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) / 2.0;
    let (h, s) = if (max - min).abs() < 1e-9 {
        (0.0, 0.0)
    } else {
        let d = max - min;
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let mut h = if (max - rf).abs() < 1e-9 {
            (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
        } else if (max - gf).abs() < 1e-9 {
            (bf - rf) / d + 2.0
        } else {
            (rf - gf) / d + 4.0
        };
        h /= 6.0;
        (h * 360.0, s * 100.0)
    };

    // Standard sRGB to OKLab and OKLCH conversion (Bjorn Ottosson matrix).
    let lin = |c: f64| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lr = lin(rf);
    let lg = lin(gf);
    let lb = lin(bf);
    let l_ = (0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb).cbrt();
    let m_ = (0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb).cbrt();
    let s_ = (0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb).cbrt();
    let ok_l = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
    let ok_a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
    let ok_b = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;
    let ok_c = ok_a.hypot(ok_b);
    let mut ok_h = ok_b.atan2(ok_a).to_degrees();
    if ok_h < 0.0 {
        ok_h += 360.0;
    }

    let rel_lum = 0.2126 * lr + 0.7152 * lg + 0.0722 * lb;
    let vs_white = 1.05 / (rel_lum + 0.05);
    let vs_black = (rel_lum + 0.05) / 0.05;

    ColorFormats {
        hex: format!("#{padded}").to_uppercase(),
        rgb: format!("rgb({r}, {g}, {b})"),
        hsl: format!("hsl({:.0}, {:.0}%, {:.0}%)", h, s, l * 100.0),
        oklch: format!("oklch({:.3} {:.3} {:.1})", ok_l, ok_c, ok_h),
        r,
        g,
        b,
        vs_white,
        vs_black,
    }
}

/// Decomposed URL components for inspection and per-parameter copy actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlParts {
    pub scheme: String,
    pub host: String,
    pub path: String,
    pub params: Vec<(String, String)>,
}

/// Splits a raw URL string into scheme, host, path, and ordered query key/value pairs.
pub fn parse_url_parts(raw: &str) -> UrlParts {
    let (scheme, rest) = raw.split_once("://").unwrap_or(("http", raw));
    let (before_frag, _) = rest.split_once('#').unwrap_or((rest, ""));
    let (authority_and_path, query) = before_frag.split_once('?').unwrap_or((before_frag, ""));
    let (host, path) = match authority_and_path.find('/') {
        Some(idx) => (
            authority_and_path[..idx].to_owned(),
            authority_and_path[idx..].to_owned(),
        ),
        None => (authority_and_path.to_owned(), String::new()),
    };
    let params = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (k.to_owned(), v.to_owned())
        })
        .collect();
    UrlParts {
        scheme: scheme.to_owned(),
        host,
        path,
        params,
    }
}

/// Formatted representations of a Unix timestamp (seconds or milliseconds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimestampFormats {
    pub iso_local: String,
    pub iso_utc: String,
    pub seconds: String,
    pub millis: String,
}

/// Formats a Unix timestamp string using UTC (`offset_secs = 0`).
///
/// Call [`format_unix_timestamp_with_offset`] with the platform's local UTC offset
/// when local wall-clock display is desired.
pub fn format_unix_timestamp(raw: &str) -> TimestampFormats {
    format_unix_timestamp_with_offset(raw, 0)
}

/// Formats a Unix timestamp string (10-digit seconds or >=13-digit milliseconds) using
/// a caller-supplied UTC offset in seconds.
pub fn format_unix_timestamp_with_offset(raw: &str, offset_secs: i32) -> TimestampFormats {
    let val = raw.parse::<i64>().unwrap_or(0);
    let (secs, ms) = if raw.trim().trim_start_matches('-').len() >= 13 {
        (val.div_euclid(1000), val)
    } else {
        (val, val.saturating_mul(1000))
    };
    let (year, month, day, hour, min, sec) = civil_from_unix_seconds(secs);
    let local_secs = secs.saturating_add(i64::from(offset_secs));
    let (ly, lm, ld, lh, lmin, lsec) = civil_from_unix_seconds(local_secs);
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs_off = offset_secs.unsigned_abs();
    let off_h = abs_off / 3600;
    let off_m = (abs_off % 3600) / 60;

    TimestampFormats {
        iso_local: format!(
            "{ly:04}-{lm:02}-{ld:02} {lh:02}:{lmin:02}:{lsec:02} {sign}{off_h:02}:{off_m:02}"
        ),
        iso_utc: format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z"),
        seconds: secs.to_string(),
        millis: ms.to_string(),
    }
}

/// Howard Hinnant's civil-from-days algorithm in pure Rust without external date crates.
fn civil_from_unix_seconds(unix_secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = unix_secs.div_euclid(86_400);
    let rem = unix_secs.rem_euclid(86_400);
    let hour = (rem / 3600) as u32;
    let min = ((rem % 3600) / 60) as u32;
    let sec = (rem % 60) as u32;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32, hour, min, sec)
}

/// Offline-decoded JSON Web Token segments and expiration status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JwtParts {
    pub alg: String,
    pub header: String,
    pub payload: String,
    pub signature: String,
    pub is_expired: Option<bool>,
}

/// Decodes a JWT string offline without verifying cryptographic signatures.
pub fn decode_jwt(raw: &str) -> JwtParts {
    let mut segments = raw.split('.');
    let h_raw = segments.next().unwrap_or("");
    let p_raw = segments.next().unwrap_or("");
    let s_raw = segments.next().unwrap_or("");
    let header_text = decode_base64_utf8(h_raw).unwrap_or_default();
    let payload_text = decode_base64_utf8(p_raw).unwrap_or_default();

    let alg = serde_json::from_str::<serde_json::Value>(&header_text)
        .ok()
        .and_then(|v| v["alg"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "JWT".to_owned());

    let is_expired = serde_json::from_str::<serde_json::Value>(&payload_text)
        .ok()
        .and_then(|v| v["exp"].as_i64())
        .map(|exp| {
            let now_s = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            exp < now_s
        });

    JwtParts {
        alg,
        header: pretty_json_or_raw(&header_text),
        payload: pretty_json_or_raw(&payload_text),
        signature: s_raw.to_owned(),
        is_expired,
    }
}

fn pretty_json_or_raw(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .and_then(|v| serde_json::to_string_pretty(&v))
        .unwrap_or_else(|_| raw.to_owned())
}

/// Decodes a Base64 or Base64URL string into valid UTF-8 text.
pub fn decode_base64_utf8(input: &str) -> Option<String> {
    let bytes = decode_base64_bytes(input)?;
    String::from_utf8(bytes).ok()
}

/// Decodes raw Base64 or Base64URL payloads into owned bytes for UTF-8 text or inline image previews.
pub fn decode_base64_bytes(input: &str) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits: u8 = 0;

    for b in input.bytes() {
        if b == b'=' || b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            buf.push(((acc >> bits) & 0xFF) as u8);
        }
    }

    Some(buf)
}

/// Semantic syntax token classification emitted by [`tokenize_syntax`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxTokenKind {
    Muted,
    Purple,
    Green,
    Amber,
}

/// Lightweight deterministic lexical tokenizer emitting strictly ordered UTF-8 byte ranges.
pub fn tokenize_syntax(text: &str, is_json: bool) -> Vec<(Range<usize>, SyntaxTokenKind)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];

        if !is_json && ((b == b'/' && i + 1 < len && bytes[i + 1] == b'/') || b == b'#') {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push((start..i, SyntaxTokenKind::Muted));
            continue;
        }

        if b == b'"' || (!is_json && b == b'\'') {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' {
                    break;
                }
                i += 1;
            }
            let mut look = i;
            while look < len && bytes[look] == b' ' {
                look += 1;
            }
            let is_json_key = is_json && look < len && bytes[look] == b':';
            let kind = if is_json_key {
                SyntaxTokenKind::Purple
            } else {
                SyntaxTokenKind::Green
            };
            out.push((start..i, kind));
            continue;
        }

        if b.is_ascii_digit()
            && (i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_'))
        {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.') {
                i += 1;
            }
            out.push((start..i, SyntaxTokenKind::Amber));
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &text[start..i];
            let is_kw = matches!(
                word,
                "fn" | "let"
                    | "mut"
                    | "pub"
                    | "struct"
                    | "enum"
                    | "impl"
                    | "return"
                    | "async"
                    | "await"
                    | "const"
                    | "function"
                    | "import"
                    | "export"
                    | "def"
                    | "class"
                    | "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "UPDATE"
                    | "true"
                    | "false"
                    | "null"
                    | "None"
                    | "Some"
                    | "Ok"
                    | "Err"
            );
            if is_kw {
                out.push((start..i, SyntaxTokenKind::Purple));
            }
            continue;
        }

        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_wcag_and_oklch_for_primary_blue() {
        let info = compute_color_formats("#3B82F6");
        assert_eq!(info.hex, "#3B82F6");
        assert_eq!(info.rgb, "rgb(59, 130, 246)");
        assert!(info.oklch.starts_with("oklch(0.62"));
        assert!(info.vs_black > 5.0);
        assert!(info.vs_white > 3.0);

        let white = compute_color_formats("#FFFFFF");
        assert_eq!(white.r, 255);
        assert_eq!(white.g, 255);
        assert_eq!(white.b, 255);
        assert!((white.vs_black - 21.0).abs() < 0.01);
        assert!((white.vs_white - 1.0).abs() < 0.01);

        let fallback = compute_color_formats("not-a-color");
        assert_eq!(fallback.hex, "#3B82F6");
    }

    #[test]
    fn parses_url_scheme_host_and_query_params() {
        let parsed =
            parse_url_parts("https://example.com/docs/intro?utm_source=x&key=val&empty=&flag");
        assert_eq!(parsed.scheme, "https");
        assert_eq!(parsed.host, "example.com");
        assert_eq!(
            parsed.params,
            vec![
                ("utm_source".to_owned(), "x".to_owned()),
                ("key".to_owned(), "val".to_owned()),
                ("empty".to_owned(), String::new()),
                ("flag".to_owned(), String::new()),
            ]
        );

        let bare = parse_url_parts("localhost:8080/health");
        assert_eq!(bare.scheme, "http");
        assert_eq!(bare.host, "localhost:8080");
        assert!(bare.params.is_empty());
    }

    #[test]
    fn formats_unix_epoch_and_modern_timestamp() {
        assert_eq!(format_unix_timestamp("0").iso_utc, "1970-01-01T00:00:00Z");
        assert_eq!(
            format_unix_timestamp("0").iso_local,
            "1970-01-01 00:00:00 +00:00"
        );
        assert_eq!(
            format_unix_timestamp("1700000000").iso_utc,
            "2023-11-14T22:13:20Z"
        );
        assert_eq!(
            format_unix_timestamp_with_offset("1700000000", 8 * 3600).iso_local,
            "2023-11-15 06:13:20 +08:00"
        );
        let neg_off = format_unix_timestamp_with_offset("1700000000000", -5 * 3600);
        assert_eq!(neg_off.iso_local, "2023-11-14 17:13:20 -05:00");
        assert_eq!(neg_off.seconds, "1700000000");
        assert_eq!(neg_off.millis, "1700000000000");
    }

    #[test]
    fn decodes_base64_url_safe_jwt_segments() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig";
        let parts = decode_jwt(jwt);
        assert_eq!(parts.alg, "HS256");
        assert!(parts.header.contains("HS256"));
        assert!(parts.payload.contains("1234567890"));
        assert_eq!(parts.signature, "sig");
        assert_eq!(parts.is_expired, None);

        // `{"exp": 1}` indicates an expired token.
        let expired_jwt = "eyJhbGciOiJFUzI1NiJ9.eyJleHAiOjF9.s";
        assert_eq!(decode_jwt(expired_jwt).is_expired, Some(true));
    }

    #[test]
    fn decodes_standard_and_url_safe_base64_payloads() {
        assert_eq!(
            decode_base64_utf8("SGVsbG8sIENsaXBib2FyZFgh\n"),
            Some("Hello, ClipboardX!".to_owned())
        );
        // Base64URL without padding: `_`=63, `-`=62, `_`=63, `w`=48 -> 0xFF 0xEF 0xF0.
        assert_eq!(decode_base64_bytes("_-_w"), Some(vec![0xff, 0xef, 0xf0]));
        assert_eq!(decode_base64_utf8("_-_w"), None);
        // Invalid character rejected.
        assert_eq!(decode_base64_bytes("abc$def"), None);
    }

    #[test]
    fn lexical_highlighter_respects_utf8_boundaries_and_non_overlapping_ranges() {
        let sample = "{\n  \"title\": \"剪贴板\",\n  \"count\": 42,\n  \"ok\": true\n}";
        let tokens = tokenize_syntax(sample, true);
        assert!(!tokens.is_empty());

        let mut prev_end = 0;
        for (range, _) in &tokens {
            assert!(range.start >= prev_end);
            assert!(sample.is_char_boundary(range.start));
            assert!(sample.is_char_boundary(range.end));
            prev_end = range.end;
        }

        // Verify expected JSON token kinds: key=Purple, string=Green, number=Amber, bool=Purple.
        let extracted: Vec<(&str, SyntaxTokenKind)> = tokens
            .iter()
            .map(|(r, k)| (&sample[r.clone()], *k))
            .collect();
        assert!(extracted.contains(&("\"title\"", SyntaxTokenKind::Purple)));
        assert!(extracted.contains(&("\"剪贴板\"", SyntaxTokenKind::Green)));
        assert!(extracted.contains(&("42", SyntaxTokenKind::Amber)));
        assert!(extracted.contains(&("true", SyntaxTokenKind::Purple)));

        // Non-JSON code recognizes comments and keywords across multi-byte UTF-8 boundaries.
        let code = concat!("/", "/ café header\npub fn demo() { let x = '剪贴板'; }\n");
        let code_tokens: Vec<(&str, SyntaxTokenKind)> = tokenize_syntax(code, false)
            .into_iter()
            .map(|(r, k)| (&code[r], k))
            .collect();
        assert_eq!(code_tokens[0].1, SyntaxTokenKind::Muted);
        assert!(code_tokens.contains(&("pub", SyntaxTokenKind::Purple)));
        assert!(code_tokens.contains(&("fn", SyntaxTokenKind::Purple)));
        assert!(code_tokens.contains(&("'剪贴板'", SyntaxTokenKind::Green)));
    }
}
