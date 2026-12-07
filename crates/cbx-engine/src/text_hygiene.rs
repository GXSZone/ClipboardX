//! Preview text sanitization, secret pattern detection, bounded ignore-regex validation,
//! byte-size formatting, and ordered plain-text multi-selection concatenation.

use std::sync::OnceLock;

use regex::{Regex, RegexBuilder};

use crate::search::MAX_REGEX_PATTERN_BYTES;

pub(crate) const SEARCH_TEXT_INDEX_LIMIT_BYTES: usize = 64 * 1024;
pub(crate) const PREVIEW_TRUNCATE_CHARS: usize = 240;
const MAX_REGEX_SIZE_LIMIT: usize = 256 * 1024;
const MAX_SECRET_SCAN_BYTES: usize = 256 * 1024;

/// Sanitizes display-only `preview_text` by removing `U+FFFC` (object replacement character),
/// BiDi override, isolate, and directional marks (`U+202A..=U+202E`, `U+2066..=U+2069`,
/// `U+200E`, `U+200F`, `U+061C`), BOM (`U+FEFF`), and invisible control characters while folding
/// line breaks and tabs into single spaces. Raw `payload_inline` and `blob_ref` bytes stay untouched.
pub fn sanitize_preview_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;

    for ch in raw.chars() {
        if matches!(
            ch,
            '\u{FFFC}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{061C}'
                | '\u{FEFF}'
        ) {
            continue;
        }
        if matches!(
            ch,
            '\r' | '\n' | '\t' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        ) {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if ch == ' ' {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }

    out
}

/// Returns `true` when `text` contains a high-confidence secret credential pattern such as
/// PEM private key headers (`-----BEGIN ... PRIVATE KEY-----`), GitHub tokens (`ghp_`, `gho_`,
/// `github_pat_`), OpenAI or Anthropic API keys (`sk-`, `sk-ant-`, `sk-proj-`), AWS Access Keys
/// (`AKIA[0-9A-Z]{16}`), Stripe live keys, Slack tokens, or Google API keys.
///
/// Designed to avoid false positives on ordinary source code and prose while staying bounded
/// by `RegexBuilder::size_limit(256 * 1024)`.
pub fn is_high_confidence_secret_text(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let slice = truncate_utf8_bytes(text, MAX_SECRET_SCAN_BYTES);

    static HIGH_CONFIDENCE_RE: OnceLock<Option<Regex>> = OnceLock::new();
    let direct_re = HIGH_CONFIDENCE_RE.get_or_init(|| {
        RegexBuilder::new(concat!(
            r"-----BEGIN [A-Z0-9 ]{0,32}PRIVATE KEY-----",
            r"|(?:^|[^A-Za-z0-9_])(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,255}(?:$|[^A-Za-z0-9_])",
            r"|(?:^|[^A-Za-z0-9_])github_pat_[A-Za-z0-9_]{22,255}(?:$|[^A-Za-z0-9_])",
            r"|(?:^|[^A-Za-z0-9_-])sk-ant-[A-Za-z0-9_-]{20,255}(?:$|[^A-Za-z0-9_-])",
            r"|(?:^|[^A-Za-z0-9_-])sk-proj-[A-Za-z0-9_-]{20,255}(?:$|[^A-Za-z0-9_-])",
            r"|(?:^|[^A-Za-z0-9])(?:AKIA|ASIA)[0-9A-Z]{16}(?:$|[^A-Za-z0-9])",
            r"|(?:^|[^A-Za-z0-9_])(?:sk|rk)_live_[A-Za-z0-9]{20,255}(?:$|[^A-Za-z0-9_])",
            r"|(?:^|[^A-Za-z0-9_-])xox[bpoa]-[A-Za-z0-9-]{20,255}(?:$|[^A-Za-z0-9_-])",
            r"|(?:^|[^A-Za-z0-9_-])AIza[0-9A-Za-z_-]{35}(?:$|[^A-Za-z0-9_-])",
        ))
        .size_limit(MAX_REGEX_SIZE_LIMIT)
        .dfa_size_limit(MAX_REGEX_SIZE_LIMIT)
        .build()
        .ok()
    });
    if direct_re.as_ref().is_some_and(|re| re.is_match(slice)) {
        return true;
    }

    // Classic `sk-<alnum>` API keys: require mixed digits and letters to avoid false positives
    // on plain English identifiers or hyphenated CSS tokens.
    static CLASSIC_SK_RE: OnceLock<Option<Regex>> = OnceLock::new();
    let sk_re = CLASSIC_SK_RE.get_or_init(|| {
        RegexBuilder::new(r"(?:^|[^A-Za-z0-9_-])(sk-([A-Za-z0-9]{20,255}))(?:$|[^A-Za-z0-9_-])")
            .size_limit(MAX_REGEX_SIZE_LIMIT)
            .dfa_size_limit(MAX_REGEX_SIZE_LIMIT)
            .build()
            .ok()
    });
    if let Some(re) = sk_re.as_ref() {
        for caps in re.captures_iter(slice) {
            if let Some(body) = caps.get(2).map(|m| m.as_str()) {
                let has_alpha = body.bytes().any(|b| b.is_ascii_alphabetic());
                let has_digit = body.bytes().any(|b| b.is_ascii_digit());
                if has_alpha && has_digit {
                    return true;
                }
            }
        }
    }

    false
}

fn compile_ignore_regex(pattern: &str) -> Result<Regex, String> {
    let pat = pattern.trim();
    if pat.is_empty() {
        return Err("ignore regex pattern must not be empty".to_owned());
    }
    if pat.len() > MAX_REGEX_PATTERN_BYTES {
        return Err(format!(
            "ignore regex pattern exceeds {MAX_REGEX_PATTERN_BYTES} bytes"
        ));
    }
    RegexBuilder::new(pat)
        .size_limit(MAX_REGEX_SIZE_LIMIT)
        .dfa_size_limit(MAX_REGEX_SIZE_LIMIT)
        .build()
        .map_err(|err| err.to_string())
}

/// Validates a user-defined ignore regex pattern using the exact same length and
/// NFA/DFA size bounds enforced by [`matches_any_ignore_regex`].
pub fn validate_ignore_regex(pattern: &str) -> Result<(), String> {
    compile_ignore_regex(pattern).map(|_| ())
}

/// Evaluates user-defined ignore regex rules against `text`.
/// Invalid, oversized (> 512 bytes), or size-limit-exceeding patterns are safely skipped.
pub fn matches_any_ignore_regex(text: &str, rules: &[String]) -> bool {
    if text.is_empty() || rules.is_empty() {
        return false;
    }
    for rule in rules {
        let Ok(re) = compile_ignore_regex(rule) else {
            continue;
        };
        if re.is_match(text) {
            return true;
        }
    }
    false
}

/// Formats a raw byte count into human-readable `B`, `KB`, or `MB` units.
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Concatenates non-empty plain-text segments in selection order separated by `separator`.
pub fn merge_plain_texts_in_order(segments: &[String], separator: &str) -> String {
    segments
        .iter()
        .filter(|segment| !segment.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(separator)
}

/// Truncates `s` to at most `max_bytes` along a valid UTF-8 character boundary.
pub(crate) fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(crate) fn truncate_preview(s: &str) -> String {
    let sanitized = sanitize_preview_text(s);
    if sanitized.chars().count() <= PREVIEW_TRUNCATE_CHARS {
        return sanitized;
    }
    let mut out: String = sanitized.chars().take(PREVIEW_TRUNCATE_CHARS).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_confidence_secret_and_ignore_regex_filters_are_accurate_and_safe() {
        assert!(is_high_confidence_secret_text(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----"
        ));
        assert!(is_high_confidence_secret_text(
            "-----BEGIN RSA PRIVATE KEY-----\nMIIE..."
        ));
        assert!(is_high_confidence_secret_text(
            "export TOKEN=ghp_AbCdEfGhIjKlMnOpQrStUvWxYz1234567890"
        ));
        assert!(is_high_confidence_secret_text(
            "gho_1234567890abcdef1234567890abcdef"
        ));
        assert!(is_high_confidence_secret_text(
            "github_pat_11ABCDEF0123456789_abcdef0123456789"
        ));
        assert!(is_high_confidence_secret_text(
            "OPENAI_API_KEY=sk-AbCdEf1234567890GhIjKlMn"
        ));
        assert!(is_high_confidence_secret_text(
            "sk-ant-api03-AbCdEf1234567890XyZ98765432"
        ));
        assert!(is_high_confidence_secret_text(
            "aws_access_key_id = AKIAIOSFODNN7EXAMPLE"
        ));

        // Ordinary code and prose must not trigger false positives.
        assert!(!is_high_confidence_secret_text(
            "fn detect(s: &str) -> bool { s.starts_with(\"ghp_\") || s.starts_with(\"sk-\") }"
        ));
        assert!(!is_high_confidence_secret_text(
            "const CLASS = \"sk-button-primary-large-disabled\";"
        ));
        assert!(!is_high_confidence_secret_text(
            "const DOC = \"-----BEGIN ... PRIVATE KEY-----\";"
        ));
        assert!(!is_high_confidence_secret_text("AKIA12345"));
        assert!(!is_high_confidence_secret_text(""));

        let rules = vec![
            "[invalid-unclosed".to_owned(),
            "a".repeat(MAX_REGEX_PATTERN_BYTES + 10),
            "a{100000}".to_owned(),
            r"^SECRET_PREFIX_\d{4}$".to_owned(),
        ];
        assert!(matches_any_ignore_regex("SECRET_PREFIX_2026", &rules));
        assert!(!matches_any_ignore_regex("ordinary clipboard line", &rules));
    }

    #[test]
    fn validate_ignore_regex_enforces_empty_length_syntax_and_size_limits() {
        assert!(validate_ignore_regex("").is_err());
        assert!(validate_ignore_regex("   \t\n").is_err());
        assert!(validate_ignore_regex(&"a".repeat(MAX_REGEX_PATTERN_BYTES + 1)).is_err());
        assert!(validate_ignore_regex("[unclosed(").is_err());
        assert!(validate_ignore_regex("a{100000}").is_err());

        assert!(validate_ignore_regex(&"a".repeat(MAX_REGEX_PATTERN_BYTES)).is_ok());
        assert!(validate_ignore_regex(r"  ^SECRET_PREFIX_\d{4}$  ").is_ok());
    }

    #[test]
    fn merges_plain_texts_in_selection_order_skipping_empty_segments() {
        let segments = vec![
            "alpha".to_owned(),
            String::new(),
            "beta".to_owned(),
            "gamma".to_owned(),
        ];
        assert_eq!(
            merge_plain_texts_in_order(&segments, "\n"),
            "alpha\nbeta\ngamma"
        );
        assert_eq!(
            merge_plain_texts_in_order(&segments, " "),
            "alpha beta gamma"
        );
        assert_eq!(merge_plain_texts_in_order(&[String::new()], "\n"), "");
    }
}
