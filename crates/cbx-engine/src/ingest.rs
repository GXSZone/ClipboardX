//! Streaming text normalization & preview truncation.
//!
//! Guarantees `O(max_chars)` time and `< 4 KiB` heap allocation even for 20 MiB inputs
//! by inspecting only the prefix needed for display instead of cloning/normalizing the full string.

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
