//! Search query language (`type:` / `app:` / `tag:` filters, `/regex/`, free text), bounded
//! regex compilation and UTF-8 safe match highlighting.
use std::ops::Range;

use cbx_domain::FilterTab;
use regex::{Regex, RegexBuilder};

use crate::text_hygiene::MAX_REGEX_PATTERN_BYTES;

/// Compiled-program size cap for user regexes.
pub const MAX_REGEX_SIZE_LIMIT: usize = 256 * 1024;
pub fn merge_ranges(mut ranges: Vec<Range<usize>>, max_ranges: usize) -> Vec<Range<usize>> {
    if ranges.is_empty() || max_ranges == 0 {
        return Vec::new();
    }
    ranges.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len().min(max_ranges));
    for r in ranges {
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
        } else {
            if merged.len() >= max_ranges {
                break;
            }
            merged.push(r);
        }
    }
    merged
}
/// Checks whether `slice` starts with a case-insensitive match for `needle_lower_chars`,
/// returning the matched UTF-8 byte length on success without allocating full-text buffers.
pub fn match_case_insensitive_prefix(slice: &str, needle_lower_chars: &[char]) -> Option<usize> {
    let mut matched = 0usize;
    for (byte_idx, ch) in slice.char_indices() {
        for lower_ch in ch.to_lowercase() {
            if matched >= needle_lower_chars.len() || lower_ch != needle_lower_chars[matched] {
                return None;
            }
            matched += 1;
        }
        if matched == needle_lower_chars.len() {
            return Some(byte_idx + ch.len_utf8());
        }
    }
    None
}
/// Streaming single-pass case-insensitive first-match scanner (zero full-text `Vec<char>` allocation).
pub fn find_first_case_insensitive_range(haystack: &str, needle: &str) -> Option<Range<usize>> {
    let needle_chars: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    let first_needle = *needle_chars.first()?;

    for (byte_start, ch) in haystack.char_indices() {
        if ch.to_lowercase().next() != Some(first_needle) {
            continue;
        }
        if let Some(byte_len) =
            match_case_insensitive_prefix(&haystack[byte_start..], &needle_chars)
            && byte_len > 0
        {
            return Some(byte_start..byte_start + byte_len);
        }
    }
    None
}
/// Streaming case-insensitive range collector capped at `max_total` total ranges.
pub fn collect_case_insensitive_ranges(
    haystack: &str,
    needle: &str,
    max_total: usize,
    out: &mut Vec<Range<usize>>,
) {
    if out.len() >= max_total {
        return;
    }
    let needle_chars: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    let Some(&first_needle) = needle_chars.first() else {
        return;
    };

    let mut pos = 0usize;
    while pos < haystack.len() && out.len() < max_total {
        let mut iter = haystack[pos..].char_indices();
        let Some((_, ch)) = iter.next() else {
            break;
        };
        if ch.to_lowercase().next() == Some(first_needle)
            && let Some(byte_len) = match_case_insensitive_prefix(&haystack[pos..], &needle_chars)
            && byte_len > 0
        {
            out.push(pos..pos + byte_len);
            pos += byte_len;
            continue;
        }
        pos += ch.len_utf8();
    }
}
/// Maximum number of highlight ranges emitted for a single text entry to prevent UI layout stalls.
pub const MAX_HIGHLIGHT_RANGES: usize = 256;
pub fn compile_safe_regex_result(pattern: &str) -> Result<Regex, String> {
    if pattern.len() > MAX_REGEX_PATTERN_BYTES {
        return Err(format!(
            "regex pattern exceeds {MAX_REGEX_PATTERN_BYTES}-byte limit"
        ));
    }
    RegexBuilder::new(pattern)
        .size_limit(MAX_REGEX_SIZE_LIMIT)
        .dfa_size_limit(MAX_REGEX_SIZE_LIMIT)
        .build()
        .map_err(|err| err.to_string())
}
pub fn compile_safe_regex(pattern: &str) -> Option<Regex> {
    compile_safe_regex_result(pattern).ok()
}
/// Validates any `/pattern/` regex extracted into `parsed`, returning the concrete compilation or
/// size-limit error when the expression cannot be evaluated so callers can distinguish invalid
/// regex syntax from zero matching records.
pub fn validate_query_regex(parsed: &ParsedQuery) -> Result<(), String> {
    if let Some(pat) = parsed.regex_pattern.as_deref() {
        compile_safe_regex_result(pat).map(|_| ())
    } else {
        Ok(())
    }
}
/// Structured search query extracted from raw user search bar input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuery {
    pub type_filter: Option<FilterTab>,
    pub app_filter: Option<String>,
    /// Multi-tag `AND` of `OR` groups: every inner `Vec<String>` contains lowercase `#`-stripped
    /// tag alternatives separated by `|` (`tag:work tag:rust|go`).
    pub tag_filters: Vec<Vec<String>>,
    pub regex_pattern: Option<String>,
    pub free_text: String,
}
impl ParsedQuery {
    /// Returns whether the user entered any active search keyword, regex, or filter prefix.
    pub fn has_filters(&self) -> bool {
        self.type_filter.is_some()
            || self.app_filter.is_some()
            || !self.tag_filters.is_empty()
            || self.regex_pattern.is_some()
            || !self.free_text.is_empty()
    }
}
/// Evaluates whether `item_tags` satisfies every `AND` clause in `tag_filters`, where each clause
/// is a non-empty `OR` group of lowercase `#`-stripped tag names matched case-insensitively.
pub fn tags_match_filter_groups(item_tags: &[String], tag_filters: &[Vec<String>]) -> bool {
    if tag_filters.is_empty() {
        return true;
    }
    if item_tags.is_empty() {
        return false;
    }

    tag_filters.iter().all(|or_group| {
        if or_group.is_empty() {
            return true;
        }
        item_tags.iter().any(|item_tag| {
            let clean = item_tag.trim().trim_start_matches('#').trim();
            if clean.is_ascii() {
                or_group.iter().any(|want| clean.eq_ignore_ascii_case(want))
            } else {
                let lower = clean.to_lowercase();
                or_group.iter().any(|want| want == &lower)
            }
        })
    })
}
/// Parses optional search prefixes (`type:image`, `app:editor`, `tag:work|rust`, `/regex/`) out of `raw`.
pub fn parse_query(raw: &str) -> ParsedQuery {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('/') && trimmed.ends_with('/') {
        return ParsedQuery {
            type_filter: None,
            app_filter: None,
            tag_filters: Vec::new(),
            regex_pattern: Some(trimmed[1..trimmed.len() - 1].to_owned()),
            free_text: String::new(),
        };
    }

    let mut type_filter = None;
    let mut app_filter = None;
    let mut tag_filters = Vec::new();
    let mut free_tokens = Vec::new();

    for token in trimmed.split_whitespace() {
        if let Some(val) = token.strip_prefix("type:") {
            match val.to_ascii_lowercase().as_str() {
                "text" => type_filter = Some(FilterTab::Text),
                "image" | "img" => type_filter = Some(FilterTab::Image),
                "code" | "json" | "jwt" => type_filter = Some(FilterTab::Code),
                "color" | "hex" => type_filter = Some(FilterTab::Color),
                "files" | "file" | "dir" => type_filter = Some(FilterTab::Files),
                "favorites" | "favorite" | "fav" | "star" | "starred" => {
                    type_filter = Some(FilterTab::Favorites)
                }
                "account" | "accounts" | "vault" => type_filter = Some(FilterTab::Accounts),
                _ => free_tokens.push(token),
            }
        } else if let Some(val) = token.strip_prefix("app:")
            && !val.is_empty()
        {
            app_filter = Some(val.to_lowercase());
        } else if let Some(val) = token
            .strip_prefix("tag:")
            .or_else(|| token.strip_prefix("TAG:"))
        {
            let mut group: Vec<String> = Vec::new();
            for alt in val.split('|') {
                let norm = alt.trim().trim_start_matches('#').trim().to_lowercase();
                if !norm.is_empty() && !group.contains(&norm) {
                    group.push(norm);
                }
            }
            if !group.is_empty() {
                tag_filters.push(group);
            } else {
                free_tokens.push(token);
            }
        } else {
            free_tokens.push(token);
        }
    }

    ParsedQuery {
        type_filter,
        app_filter,
        tag_filters,
        regex_pattern: None,
        free_text: free_tokens.join(" "),
    }
}
/// Computes strictly ordered, non-overlapping UTF-8 byte ranges in `text` matching `raw_query`
/// (supports `/regex/` and multi-token case-insensitive free text) for UI highlight spans,
/// capped at [`MAX_HIGHLIGHT_RANGES`] to avoid layout stalls on massive repetitive inputs.
pub fn highlight_match_ranges(text: &str, raw_query: &str) -> Vec<Range<usize>> {
    if text.is_empty() || raw_query.trim().is_empty() {
        return Vec::new();
    }
    let parsed = parse_query(raw_query);
    let mut raw_ranges = Vec::new();

    if let Some(pat) = &parsed.regex_pattern {
        if let Some(re) = compile_safe_regex(pat) {
            for mat in re.find_iter(text) {
                if mat.start() < mat.end() {
                    raw_ranges.push(mat.start()..mat.end());
                    if raw_ranges.len() >= MAX_HIGHLIGHT_RANGES {
                        break;
                    }
                }
            }
        }
        return merge_ranges(raw_ranges, MAX_HIGHLIGHT_RANGES);
    }

    let tokens: Vec<&str> = parsed
        .free_text
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }

    for tok in tokens {
        if raw_ranges.len() >= MAX_HIGHLIGHT_RANGES {
            break;
        }
        collect_case_insensitive_ranges(text, tok, MAX_HIGHLIGHT_RANGES, &mut raw_ranges);
    }

    merge_ranges(raw_ranges, MAX_HIGHLIGHT_RANGES)
}
