//! Zero-allocation case-insensitive byte matching, ASCII subsequence pre-filtering,
//! exact/prefix bonus evaluation, and flat JSON paste-app count scanning used by [`crate::search`].

use std::collections::HashMap;

#[inline]
pub(crate) fn all_tokens_ascii_subsequence_ci(
    haystack: &[u8],
    tokens_lower: &[(&str, bool)],
) -> bool {
    for &(tok, _) in tokens_lower {
        let needle = tok.as_bytes();
        let mut ni = 0usize;
        let nlen = needle.len();
        if nlen == 0 {
            continue;
        }
        let mut want = needle[0];
        for &b in haystack {
            if b.to_ascii_lowercase() == want {
                ni += 1;
                if ni == nlen {
                    break;
                }
                want = needle[ni];
            }
        }
        if ni < nlen {
            return false;
        }
    }
    true
}

#[inline]
fn contains_ci_ascii(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let nlen = needle_lower.len();
    if nlen == 0 {
        return true;
    }
    if haystack.len() < nlen {
        return false;
    }
    let first_lo = needle_lower[0];
    let first_hi = first_lo.to_ascii_uppercase();
    let limit = haystack.len() - nlen;
    let mut i = 0;
    if first_lo == first_hi {
        while i <= limit {
            if haystack[i] == first_lo
                && haystack[i + 1..i + nlen].eq_ignore_ascii_case(&needle_lower[1..])
            {
                return true;
            }
            i += 1;
        }
    } else {
        while i <= limit {
            let b = haystack[i];
            if (b == first_lo || b == first_hi)
                && haystack[i + 1..i + nlen].eq_ignore_ascii_case(&needle_lower[1..])
            {
                return true;
            }
            i += 1;
        }
    }
    false
}

#[inline]
pub(crate) fn contains_ci(
    haystack: &str,
    needle_lower: &str,
    needle_is_ascii: bool,
    scratch: &mut String,
) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_empty() {
        return false;
    }
    if needle_is_ascii {
        return contains_ci_ascii(haystack.as_bytes(), needle_lower.as_bytes());
    }
    if !haystack.chars().any(char::is_uppercase) {
        return haystack.contains(needle_lower);
    }
    scratch.clear();
    for ch in haystack.chars() {
        for lc in ch.to_lowercase() {
            scratch.push(lc);
        }
    }
    scratch.contains(needle_lower)
}

#[inline]
pub(crate) fn eq_ci(
    raw: &str,
    needle_lower: &str,
    needle_is_ascii: bool,
    scratch: &mut String,
) -> bool {
    if needle_is_ascii {
        return raw.eq_ignore_ascii_case(needle_lower);
    }
    if !raw.chars().any(char::is_uppercase) {
        return raw == needle_lower;
    }
    scratch.clear();
    for ch in raw.chars() {
        for lc in ch.to_lowercase() {
            scratch.push(lc);
        }
    }
    scratch.as_str() == needle_lower
}

#[inline]
fn starts_with_ci_ascii(raw: &str, prefix_lower: &str) -> bool {
    raw.len() >= prefix_lower.len()
        && raw.as_bytes()[..prefix_lower.len()].eq_ignore_ascii_case(prefix_lower.as_bytes())
}

pub(crate) fn exact_or_prefix_bonus_ci(
    raw: &str,
    query_lower: &str,
    query_is_ascii: bool,
    exact_bonus: i64,
    prefix_bonus: i64,
    scratch: &mut String,
) -> i64 {
    if raw.is_empty() || query_lower.is_empty() {
        return 0;
    }
    if query_is_ascii {
        if raw.eq_ignore_ascii_case(query_lower) {
            exact_bonus
        } else if starts_with_ci_ascii(raw, query_lower) {
            prefix_bonus
        } else if raw
            .split_whitespace()
            .any(|word| starts_with_ci_ascii(word, query_lower))
        {
            prefix_bonus / 2
        } else {
            0
        }
    } else {
        scratch.clear();
        for ch in raw.chars() {
            for lc in ch.to_lowercase() {
                scratch.push(lc);
            }
        }
        if scratch.as_str() == query_lower {
            exact_bonus
        } else if scratch.starts_with(query_lower) {
            prefix_bonus
        } else if scratch
            .split_whitespace()
            .any(|word| word.starts_with(query_lower))
        {
            prefix_bonus / 2
        } else {
            0
        }
    }
}

/// Parses a flat JSON object `{"app":count,...}` without heap allocations, falling back to
/// `serde_json` only if string escapes are encountered.
fn sum_matching_paste_app_counts(
    paste_apps_json: &str,
    active_lower: &str,
    active_is_ascii: bool,
    scratch: &mut String,
) -> u32 {
    let trimmed = paste_apps_json.trim();
    if trimmed.len() <= 2 || !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return 0;
    }
    if trimmed.contains('\\') {
        let Ok(map) = serde_json::from_str::<HashMap<String, u32>>(trimmed) else {
            return 0;
        };
        let mut total = 0u32;
        for (app_key, count) in map {
            if app_key == active_lower
                || app_key.contains(active_lower)
                || active_lower.contains(&app_key)
            {
                total = total.saturating_add(count);
            }
        }
        return total;
    }

    let bytes = trimmed.as_bytes();
    let mut i = 1usize;
    let end = bytes.len() - 1;
    let mut total = 0u32;

    while i < end {
        while i < end && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= end || bytes[i] != b'"' {
            break;
        }
        i += 1;
        let key_start = i;
        while i < end && bytes[i] != b'"' {
            i += 1;
        }
        if i >= end {
            break;
        }
        let key = &trimmed[key_start..i];
        i += 1; // closing quote
        while i < end && (bytes[i].is_ascii_whitespace() || bytes[i] == b':') {
            i += 1;
        }
        let num_start = i;
        while i < end && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if let Ok(count) = trimmed[num_start..i].parse::<u32>() {
            let matches = eq_ci(key, active_lower, active_is_ascii, scratch)
                || contains_ci(key, active_lower, active_is_ascii, scratch)
                || contains_ci(active_lower, key, key.is_ascii(), scratch);
            if matches {
                total = total.saturating_add(count);
            }
        }
    }
    total
}

pub(crate) fn compute_active_app_boost_fast(
    active_app_lower: Option<&str>,
    active_is_ascii: bool,
    source_app_raw: &str,
    paste_apps_json: &str,
    scratch: &mut String,
) -> i64 {
    let Some(active) = active_app_lower else {
        return 0;
    };
    let mut boost = 0i64;
    if !source_app_raw.is_empty()
        && (eq_ci(source_app_raw, active, active_is_ascii, scratch)
            || contains_ci(source_app_raw, active, active_is_ascii, scratch)
            || contains_ci(active, source_app_raw, source_app_raw.is_ascii(), scratch))
    {
        boost += 55;
    }
    let matched_count =
        sum_matching_paste_app_counts(paste_apps_json, active, active_is_ascii, scratch);
    if matched_count > 0 {
        let app_boost = ((f64::from(matched_count) + 1.0).ln() * 90.0)
            .round()
            .min(180.0) as i64;
        boost += app_boost;
    }
    boost
}
