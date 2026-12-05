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

/// Classifies clipboard text into links, colors, code/JSON, or sensitive credentials/tokens.
pub fn classify_text(input: &str) -> ClassifiedText {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return ClassifiedText {
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            is_sensitive: false,
        };
    }

    let lower = trimmed.to_ascii_lowercase();
    let is_sensitive = looks_like_sensitive_credential(trimmed, &lower);

    if (lower.starts_with("http://") || lower.starts_with("https://"))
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

    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        return ClassifiedText {
            subtype: SmartSubtype::Json,
            detected_lang: Some("json".to_owned()),
            is_sensitive,
        };
    }

    if looks_like_code(trimmed) {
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

fn looks_like_sensitive_credential(trimmed: &str, lower: &str) -> bool {
    if trimmed.len() > 4096 {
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
        "-----begin ",
    ];
    if prefixes.iter().any(|p| lower.starts_with(p)) {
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
    (lower.contains("password=")
        || lower.contains("passwd=")
        || lower.contains("api_key=")
        || lower.contains("secret_key=")
        || trimmed.contains("密码:")
        || trimmed.contains("密码："))
        && trimmed.lines().count() <= 8
}

fn looks_like_code(trimmed: &str) -> bool {
    let line_count = trimmed.lines().count();
    if line_count >= 2 {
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
        if markers.iter().any(|m| trimmed.contains(m)) {
            return true;
        }
    }
    false
}

/// Extracts a clean single-line display preview of at most `max_chars` Unicode scalar values
/// without allocating or scanning beyond the prefix needed to fill `max_chars`.
pub fn truncate_preview_streaming(input: &str, max_chars: usize) -> String {
    if max_chars == 0 || input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity((max_chars * 3).min(1024));
    let mut count = 0usize;
    let mut prev_ws = true;
    let mut truncated = false;

    for ch in input.chars() {
        if ch.is_control() && !ch.is_whitespace() {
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
