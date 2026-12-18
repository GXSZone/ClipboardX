//! Shared UTF-8 code-point boundary trimming for byte-capped clipboard captures.

/// Truncates `bytes` back to the nearest valid UTF-8 code-point boundary when an oversized
/// byte-limited clipboard capture may have sliced through a multi-byte UTF-8 sequence.
///
/// Leaves valid UTF-8 buffers unchanged and only trims at most 3 trailing continuation/incomplete
/// leading bytes that would otherwise decode into trailing `U+FFFD` replacement characters.
pub fn trim_utf8_bytes_to_char_boundary(bytes: &mut Vec<u8>) {
    if bytes.is_empty() || std::str::from_utf8(bytes).is_ok() {
        return;
    }
    let trim_limit = bytes.len().min(3);
    for back in 1..=trim_limit {
        let candidate_len = bytes.len() - back;
        match std::str::from_utf8(&bytes[..candidate_len]) {
            Ok(_) => {
                bytes.truncate(candidate_len);
                return;
            }
            Err(err) if err.error_len().is_none() => continue,
            Err(_) => {
                // Interior invalid UTF-8 bytes exist; check only whether the tail cut a code point.
                let tail = &bytes[candidate_len..];
                if let Some(&first) = tail.first()
                    && (first & 0xC0) != 0x80
                    && std::str::from_utf8(tail).is_err()
                {
                    bytes.truncate(candidate_len);
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod utf8_boundary_tests {
    use super::*;

    #[test]
    fn counterexample_cjk_and_emoji_byte_slice_truncation_trims_to_clean_utf8_boundary() {
        let text = "中文测试🎉末尾";
        let raw = text.as_bytes();
        // Cut inside 3-byte CJK character and inside 4-byte emoji.
        for cut in 1..raw.len() {
            let mut sliced = raw[..cut].to_vec();
            trim_utf8_bytes_to_char_boundary(&mut sliced);
            let decoded = std::str::from_utf8(&sliced);
            assert!(
                decoded.is_ok(),
                "trimmed slice at cut={cut} must be valid UTF-8"
            );
            if let Ok(s) = decoded {
                assert!(!s.contains('\u{FFFD}'));
                assert!(text.starts_with(s));
            }
        }
    }

    #[test]
    fn property_trim_utf8_never_loses_more_than_three_bytes_and_preserves_valid_strings() {
        for sample in ["", "ascii-only", "café", "剪贴板X", "🚀✨🔥Rust"] {
            let full = sample.as_bytes();
            let mut unchanged = full.to_vec();
            trim_utf8_bytes_to_char_boundary(&mut unchanged);
            assert_eq!(unchanged, full);

            for cut in 0..=full.len() {
                let mut buf = full[..cut].to_vec();
                trim_utf8_bytes_to_char_boundary(&mut buf);
                assert!(cut.saturating_sub(buf.len()) <= 3);
                assert!(std::str::from_utf8(&buf).is_ok());
            }
        }
    }
}
