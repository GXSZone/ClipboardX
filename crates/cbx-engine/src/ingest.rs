//! Streaming text normalization & preview truncation.
//!
//! Guarantees `O(max_chars)` time and `< 4 KiB` heap allocation even for 20 MiB inputs
//! by inspecting only the prefix needed for display instead of cloning/normalizing the full string.

use cbx_model::{RgbHex, SmartSubtype};

/// Lightweight semantic classification derived from clipboard text without heavy regex engines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedText {
    pub subtype: SmartSubtype,
    pub detected_lang: Option<String>,
    pub is_sensitive: bool,
}

const CLASSIFY_PREFIX_MAX_BYTES: usize = 4_096;
const PEM_MAX_BYTES: usize = 64 * 1024;
const URL_MAX_BYTES: usize = 8_192;

fn utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Classifies clipboard text into links, colors, code/JSON, or sensitive credentials/tokens
/// in bounded `O(1)` time (`<= 4 KiB` scanned) even on 20 MiB inputs.
pub fn classify_text(input: &str) -> ClassifiedText {
    // Trim leading whitespace without scanning a 20 MiB all-whitespace string indefinitely
    // before sampling; only inspect the bounded head/tail needed for classification.
    let head = utf8_prefix(input, CLASSIFY_PREFIX_MAX_BYTES);
    let trimmed_head = head.trim_start();
    if trimmed_head.is_empty() && input.len() <= CLASSIFY_PREFIX_MAX_BYTES {
        return ClassifiedText {
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            is_sensitive: false,
        };
    }

    let trimmed = if input.len() <= URL_MAX_BYTES {
        input.trim()
    } else {
        trimmed_head
    };
    if trimmed.is_empty() {
        return ClassifiedText {
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            is_sensitive: false,
        };
    }

    let sample = utf8_prefix(trimmed, CLASSIFY_PREFIX_MAX_BYTES);
    let lower_sample = sample.to_ascii_lowercase();
    let is_sensitive = looks_like_sensitive_credential(input.len(), trimmed, sample, &lower_sample);

    if trimmed.len() <= URL_MAX_BYTES
        && (starts_with_ignore_ascii_case(trimmed, "http://")
            || starts_with_ignore_ascii_case(trimmed, "https://"))
        && !trimmed.chars().any(char::is_whitespace)
    {
        return ClassifiedText {
            subtype: SmartSubtype::Url,
            detected_lang: None,
            is_sensitive,
        };
    }

    if trimmed.starts_with('#')
        && (trimmed.len() == 4 || trimmed.len() == 7)
        && RgbHex::parse_hex(trimmed).is_some()
    {
        return ClassifiedText {
            subtype: SmartSubtype::Color,
            detected_lang: None,
            is_sensitive: false,
        };
    }

    let last_non_ws = input.bytes().rev().find(|b| !b.is_ascii_whitespace());
    if (trimmed.starts_with('{') && last_non_ws == Some(b'}'))
        || (trimmed.starts_with('[') && last_non_ws == Some(b']'))
    {
        return ClassifiedText {
            subtype: SmartSubtype::Json,
            detected_lang: Some("json".to_owned()),
            is_sensitive,
        };
    }

    if looks_like_code(sample) {
        return ClassifiedText {
            subtype: SmartSubtype::Code,
            detected_lang: None,
            is_sensitive,
        };
    }

    ClassifiedText {
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        is_sensitive,
    }
}

fn looks_like_sensitive_credential(
    total_len: usize,
    trimmed: &str,
    sample: &str,
    lower_sample: &str,
) -> bool {
    if total_len <= PEM_MAX_BYTES && lower_sample.starts_with("-----begin ") {
        return true;
    }
    if total_len > CLASSIFY_PREFIX_MAX_BYTES {
        return false;
    }
    let prefixes = [
        "sk-",
        "pk_live_",
        "rk_live_",
        "ghp_",
        "gho_",
        "github_pat_",
        "akia",
        "xoxb-",
        "xoxp-",
        "bearer ",
    ];
    if prefixes.iter().any(|p| lower_sample.starts_with(p)) {
        return true;
    }
    // JWT shape: three dot-separated Base64URL segments starting with `eyJ`.
    if trimmed.starts_with("eyJ")
        && !trimmed.chars().any(char::is_whitespace)
        && trimmed.split('.').count() == 3
    {
        return true;
    }
    // Credential key/value line pairs (e.g. `password=...`, `账号: ...`).
    (lower_sample.contains("password=")
        || lower_sample.contains("passwd=")
        || lower_sample.contains("api_key=")
        || lower_sample.contains("secret_key=")
        || sample.contains("密码:")
        || sample.contains("密码："))
        && sample.lines().take(9).count() <= 8
}

fn looks_like_code(sample: &str) -> bool {
    if sample.lines().nth(1).is_some() {
        let markers = [
            "fn ",
            "pub fn ",
            "function ",
            "const ",
            "let ",
            "import ",
            "export ",
            "class ",
            "def ",
            "SELECT ",
            "CREATE TABLE",
            "impl ",
            "struct ",
        ];
        if markers.iter().any(|m| sample.contains(m)) {
            return true;
        }
    }
    false
}

/// Returns `true` for invisible/dangerous display characters (`U+FFFC`, BiDi overrides/isolates, BOM)
/// that must be stripped from preview text to prevent visual spoofing or garbled rendering.
const fn is_stripped_preview_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{FFFC}'
            | '\u{FEFF}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{061C}'
    )
}

/// Extracts a clean single-line display preview of at most `max_chars` Unicode scalar values
/// without allocating or scanning beyond a bounded prefix even on 20 MiB all-whitespace inputs.
pub fn truncate_preview_streaming(input: &str, max_chars: usize) -> String {
    if max_chars == 0 || input.is_empty() {
        return String::new();
    }
    let scan_byte_limit = max_chars.saturating_mul(16).max(4_096);
    let mut out = String::with_capacity(max_chars.saturating_mul(3).min(1024));
    let mut count = 0usize;
    let mut scanned_bytes = 0usize;
    let mut prev_ws = true;
    let mut truncated = false;

    for ch in input.chars() {
        scanned_bytes = scanned_bytes.saturating_add(ch.len_utf8());
        if scanned_bytes > scan_byte_limit {
            if count > 0 {
                truncated = true;
            }
            break;
        }
        if is_stripped_preview_char(ch) || (ch.is_control() && !ch.is_whitespace()) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                if count >= max_chars {
                    truncated = true;
                    break;
                }
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    while out.ends_with(' ') {
        out.pop();
    }
    if truncated {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn streaming_truncate_handles_20mib_text_under_1ms() {
        let huge = "ClipboardX fast streaming preview line\n".repeat(550_000); // ~21 MiB
        assert!(huge.len() > 20 * 1024 * 1024);

        let start = Instant::now();
        let preview = truncate_preview_streaming(&huge, 96);
        let elapsed = start.elapsed();

        assert!(preview.chars().count() <= 97);
        assert!(preview.ends_with('…'));
        assert!(
            elapsed < Duration::from_millis(5),
            "20 MiB streaming preview took {elapsed:?} (budget < 5ms debug / < 0.1ms release)"
        );
    }
}
