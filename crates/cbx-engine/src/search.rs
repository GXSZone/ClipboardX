//! Multi-dimensional query parsing, bounded regex evaluation, hybrid frecency and
//! foreground-application ranking fusion, and streaming UTF-8 highlight range extraction.

use std::collections::HashMap;
use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{ClipKind, ClipSummary, FilterTab, SmartSubtype};
use cbx_storage::SearchCandidate;
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use regex::{Regex, RegexBuilder};

/// Maximum UTF-8 byte length permitted for user-supplied `/regex/` search patterns.
pub const MAX_REGEX_PATTERN_BYTES: usize = 512;
const MAX_REGEX_SIZE_LIMIT: usize = 256 * 1024;
/// Maximum number of highlight ranges emitted for a single text entry to prevent UI layout stalls.
pub const MAX_HIGHLIGHT_RANGES: usize = 256;

pub(crate) fn compile_safe_regex(pattern: &str) -> Option<Regex> {
    if pattern.len() > MAX_REGEX_PATTERN_BYTES {
        return None;
    }
    RegexBuilder::new(pattern)
        .size_limit(MAX_REGEX_SIZE_LIMIT)
        .dfa_size_limit(MAX_REGEX_SIZE_LIMIT)
        .build()
        .ok()
}

/// Runtime ranking context for hybrid frecency and foreground-app contextual search fusion.
#[derive(Debug, Clone, Copy, Default)]
pub struct SearchContext<'a> {
    pub active_app: Option<&'a str>,
    pub now_ms: i64,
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

/// Evaluates full search candidates (including complete `search_text` and `pinyin_index`),
/// ranking exact, alias, title, body, pinyin, OCR, and fuzzy hits with frecency decay while
/// keeping independently top-pinned items pinned at the top.
pub fn filter_and_rank_candidates(
    candidates: Vec<SearchCandidate>,
    parsed: &ParsedQuery,
) -> Vec<ClipSummary> {
    let sys_now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let max_cand_ts = candidates
        .iter()
        .map(|c| {
            c.last_pasted_at_ms
                .unwrap_or(c.summary.updated_at_ms)
                .max(c.summary.updated_at_ms)
        })
        .max()
        .unwrap_or(sys_now_ms);
    let now_ms = sys_now_ms.max(max_cand_ts);
    filter_and_rank_candidates_with_context(
        candidates,
        parsed,
        SearchContext {
            active_app: None,
            now_ms,
        },
    )
}

/// Evaluates full search candidates with hybrid ranking fusion:
/// - Independent top-pinned items (`pin_order.is_some()`) always remain pinned at the top
///   in ascending `pin_order`.
/// - Field priority: alias > title/first-line > body > pinyin > OCR.
/// - Exact and prefix match boosts on alias, title, body, and pinyin.
/// - Frecency boost (`ln(paste_count + 1) * 0.5^(age_hours / 72)`).
/// - Gentle contextual boost when `ctx.active_app` matches source app or prior paste destinations.
pub fn filter_and_rank_candidates_with_context(
    candidates: Vec<SearchCandidate>,
    parsed: &ParsedQuery,
    ctx: SearchContext<'_>,
) -> Vec<ClipSummary> {
    let regex = parsed.regex_pattern.as_deref().and_then(compile_safe_regex);
    if parsed.regex_pattern.is_some() && regex.is_none() {
        return Vec::new();
    }

    let mut filtered: Vec<SearchCandidate> = candidates
        .into_iter()
        .filter_map(|mut cand| {
            if let Some(tab) = parsed.type_filter
                && !matches_filter_tab(&cand.summary, tab)
            {
                return None;
            }
            if let Some(app_sub) = &parsed.app_filter {
                let matches_app = cand
                    .summary
                    .source_app_name
                    .as_deref()
                    .is_some_and(|name| name.to_lowercase().contains(app_sub));
                if !matches_app {
                    return None;
                }
            }
            if !parsed.tag_filters.is_empty()
                && !tags_match_filter_groups(&cand.summary.tags, &parsed.tag_filters)
            {
                return None;
            }
            if let Some(re) = &regex {
                let in_alias = re.is_match(&cand.summary.alias);
                let in_preview = re.is_match(&cand.summary.preview_text);
                let in_ocr = re.is_match(&cand.summary.ocr_text);
                if in_alias || in_preview || in_ocr {
                    return Some(cand);
                }
                if let Some(mat) = re.find(&cand.search_text) {
                    cand.summary.match_snippet = Some(extract_byte_window_snippet(
                        &cand.search_text,
                        mat.start(),
                        mat.end(),
                    ));
                    return Some(cand);
                }
                if let Some(derived) = cand.summary.derived_text.as_deref()
                    && let Some(mat) = re.find(derived)
                {
                    cand.summary.match_snippet =
                        Some(extract_byte_window_snippet(derived, mat.start(), mat.end()));
                    return Some(cand);
                }
                return None;
            }
            Some(cand)
        })
        .collect();

    if parsed.free_text.is_empty() {
        filtered.sort_by(|a, b| {
            compare_pin_order(&a.summary, &b.summary)
                .then_with(|| b.summary.updated_at_ms.cmp(&a.summary.updated_at_ms))
                .then_with(|| b.summary.id.0.cmp(&a.summary.id.0))
        });
        return filtered.into_iter().map(|c| c.summary).collect();
    }

    let query_lower = parsed.free_text.trim().to_lowercase();
    let tokens_lower: Vec<String> = query_lower
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    let active_app_lower = ctx
        .active_app
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::new(
        &parsed.free_text,
        CaseMatching::Ignore,
        Normalization::Smart,
        AtomKind::Fuzzy,
    );
    let min_fuzzy_only_score = (parsed.free_text.chars().count() as i64 * 18).max(32);

    let mut buf = Vec::new();
    let mut scored: Vec<(i64, ClipSummary)> = filtered
        .drain(..)
        .filter_map(|mut cand| {
            let alias_l = cand.summary.alias.trim().to_lowercase();
            let title_l =
                extract_title_line(&cand.search_text, &cand.summary.preview_text).to_lowercase();
            let preview_l = cand.summary.preview_text.to_lowercase();
            let full_l = cand.search_text.to_lowercase();
            let derived_l = cand
                .summary
                .derived_text
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            let pinyin_l = cand.pinyin_index.to_lowercase();
            let ocr_l = cand.summary.ocr_text.to_lowercase();
            let app_l = cand
                .summary
                .source_app_name
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            let tags_l: Vec<String> = cand.summary.tags.iter().map(|t| t.to_lowercase()).collect();

            let mut all_tokens_direct = true;
            let mut any_alias = false;
            let mut any_tag = false;
            let mut any_title = false;
            let mut any_preview = false;
            let mut any_deep = false;
            let mut any_derived = false;
            let mut any_pinyin = false;
            let mut any_ocr = false;
            let mut any_app = false;
            let mut deep_token: Option<&str> = None;
            let mut derived_token: Option<&str> = None;

            for tok in &tokens_lower {
                let tag_tok = tok.trim_start_matches('#');
                let hit_alias = !alias_l.is_empty() && alias_l.contains(tok);
                let hit_tag = !tag_tok.is_empty() && tags_l.iter().any(|t| t.contains(tag_tok));
                let hit_title = !title_l.is_empty() && title_l.contains(tok);
                let hit_preview = preview_l.contains(tok);
                let hit_full = full_l.contains(tok);
                let hit_derived = !derived_l.is_empty() && derived_l.contains(tok);
                let hit_pinyin = !pinyin_l.is_empty() && pinyin_l.contains(tok);
                let hit_ocr = !ocr_l.is_empty() && ocr_l.contains(tok);
                let hit_app = !app_l.is_empty() && app_l.contains(tok);

                if !(hit_alias
                    || hit_tag
                    || hit_title
                    || hit_preview
                    || hit_full
                    || hit_derived
                    || hit_pinyin
                    || hit_ocr
                    || hit_app)
                {
                    all_tokens_direct = false;
                    break;
                }
                any_alias |= hit_alias;
                any_tag |= hit_tag;
                any_title |= hit_title;
                any_preview |= hit_preview;
                if hit_full && !hit_preview {
                    any_deep = true;
                    if deep_token.is_none() {
                        deep_token = Some(tok.as_str());
                    }
                }
                if hit_derived {
                    any_derived = true;
                    if !hit_preview && !hit_full && derived_token.is_none() {
                        derived_token = Some(tok.as_str());
                    }
                }
                any_pinyin |= hit_pinyin;
                any_ocr |= hit_ocr;
                any_app |= hit_app;
            }

            let haystack = build_fuzzy_haystack(&cand);
            let fuzzy_score = pattern
                .score(Utf32Str::new(&haystack, &mut buf), &mut matcher)
                .map(i64::from);

            let base_score = if all_tokens_direct {
                let mut s = fuzzy_score.unwrap_or(80);
                // Field priority: alias > title > tags > body / derived_text > pinyin > OCR.
                if any_alias {
                    s += 2_800;
                    s += exact_or_prefix_bonus(&alias_l, &query_lower, 900, 500);
                }
                if any_title {
                    s += 1_500;
                    s += exact_or_prefix_bonus(&title_l, &query_lower, 500, 320);
                }
                if any_tag {
                    s += 1_250;
                    let q_tag = query_lower.trim_start_matches('#');
                    if !q_tag.is_empty() && tags_l.iter().any(|t| t == q_tag) {
                        s += 400;
                    }
                }
                if any_preview {
                    s += 900;
                    s += exact_or_prefix_bonus(&preview_l, &query_lower, 260, 180);
                } else if any_deep {
                    s += 720;
                    if let Some(tok) = deep_token {
                        cand.summary.match_snippet =
                            find_case_insensitive_snippet(&cand.search_text, tok);
                    }
                }
                if any_derived {
                    s += 760;
                    s += exact_or_prefix_bonus(&derived_l, &query_lower, 220, 150);
                    if !any_preview
                        && cand.summary.match_snippet.is_none()
                        && let Some(derived_raw) = cand.summary.derived_text.as_deref()
                    {
                        let snippet_tok = derived_token
                            .or_else(|| tokens_lower.first().map(String::as_str))
                            .unwrap_or("");
                        if !snippet_tok.is_empty() {
                            cand.summary.match_snippet =
                                find_case_insensitive_snippet(derived_raw, snippet_tok);
                        }
                    }
                }
                if any_pinyin {
                    s += 680;
                    s += exact_or_prefix_bonus(&pinyin_l, &query_lower, 200, 140);
                }
                if any_ocr {
                    s += 520;
                    s += exact_or_prefix_bonus(&ocr_l, &query_lower, 160, 100);
                    if !any_preview && cand.summary.match_snippet.is_none() {
                        cand.summary.match_snippet =
                            find_case_insensitive_snippet(&cand.summary.ocr_text, &tokens_lower[0]);
                    }
                }
                if any_app {
                    s += 360;
                }
                s
            } else {
                let fs = fuzzy_score?;
                if fs < min_fuzzy_only_score {
                    return None;
                }
                fs
            };

            let frecency_boost = compute_frecency_boost(
                cand.paste_count,
                cand.summary.use_count,
                cand.last_pasted_at_ms.unwrap_or(cand.summary.updated_at_ms),
                ctx.now_ms,
            );
            let app_context_boost = compute_active_app_boost(
                active_app_lower.as_deref(),
                &app_l,
                &cand.paste_apps_json,
            );

            Some((
                base_score + frecency_boost + app_context_boost,
                cand.summary,
            ))
        })
        .collect();

    scored.sort_by(|a, b| {
        compare_pin_order(&a.1, &b.1)
            .then_with(|| b.0.cmp(&a.0))
            .then_with(|| b.1.updated_at_ms.cmp(&a.1.updated_at_ms))
            .then_with(|| b.1.id.0.cmp(&a.1.id.0))
    });
    scored.into_iter().map(|(_, item)| item).collect()
}

pub(crate) fn build_fuzzy_haystack(cand: &SearchCandidate) -> String {
    if cand.summary.tags.is_empty() {
        format!(
            "{} {} {} {} {} {}",
            cand.summary.alias,
            cand.summary.preview_text,
            cand.summary.derived_text.as_deref().unwrap_or(""),
            cand.pinyin_index,
            cand.summary.ocr_text,
            cand.summary.source_app_name.as_deref().unwrap_or("")
        )
    } else {
        format!(
            "{} {} {} {} {} {} {}",
            cand.summary.alias,
            cand.summary.preview_text,
            cand.summary.derived_text.as_deref().unwrap_or(""),
            cand.pinyin_index,
            cand.summary.ocr_text,
            cand.summary.source_app_name.as_deref().unwrap_or(""),
            cand.summary.tags.join(" ")
        )
    }
}

pub(crate) fn regex_matches_candidate(re: &Regex, cand: &SearchCandidate) -> bool {
    re.is_match(&cand.summary.alias)
        || re.is_match(&cand.summary.preview_text)
        || re.is_match(&cand.summary.ocr_text)
        || re.is_match(&cand.search_text)
        || cand
            .summary
            .derived_text
            .as_deref()
            .is_some_and(|d| re.is_match(d))
}

fn compare_pin_order(a: &ClipSummary, b: &ClipSummary) -> std::cmp::Ordering {
    a.pin_order
        .is_none()
        .cmp(&b.pin_order.is_none())
        .then_with(|| a.pin_order.cmp(&b.pin_order))
}

fn extract_title_line<'a>(search_text: &'a str, preview_text: &'a str) -> &'a str {
    search_text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_else(|| preview_text.trim())
}

fn exact_or_prefix_bonus(
    field_lower: &str,
    query_lower: &str,
    exact_bonus: i64,
    prefix_bonus: i64,
) -> i64 {
    if field_lower.is_empty() || query_lower.is_empty() {
        return 0;
    }
    if field_lower == query_lower {
        exact_bonus
    } else if field_lower.starts_with(query_lower) {
        prefix_bonus
    } else if field_lower
        .split_whitespace()
        .any(|word| word.starts_with(query_lower))
    {
        prefix_bonus / 2
    } else {
        0
    }
}

/// Computes `ln(paste_count + 1) * exp_decay(age_hours)` scaled to a gentle tie-breaking boost.
fn compute_frecency_boost(
    paste_count: u32,
    use_count: u32,
    reference_ts_ms: i64,
    now_ms: i64,
) -> i64 {
    const HALF_LIFE_HOURS: f64 = 72.0;
    let age_hours = (now_ms.saturating_sub(reference_ts_ms).max(0) as f64) / 3_600_000.0;
    let decay = 0.5_f64.powf(age_hours / HALF_LIFE_HOURS);
    if paste_count > 0 {
        let freq = (f64::from(paste_count) + 1.0).ln();
        (freq * decay * 180.0).round() as i64
    } else if use_count > 1 {
        let freq = (f64::from(use_count)).ln();
        (freq * decay * 35.0).round().min(45.0) as i64
    } else {
        0
    }
}

/// Computes a gentle contextual relevance boost when the foreground app matches either
/// the source application or past paste targets recorded in `paste_apps_json`.
fn compute_active_app_boost(
    active_app_lower: Option<&str>,
    source_app_lower: &str,
    paste_apps_json: &str,
) -> i64 {
    let Some(active) = active_app_lower else {
        return 0;
    };
    let mut boost = 0i64;
    if !source_app_lower.is_empty()
        && (source_app_lower == active
            || source_app_lower.contains(active)
            || active.contains(source_app_lower))
    {
        boost += 55;
    }
    if paste_apps_json.len() > 2
        && let Ok(map) = serde_json::from_str::<HashMap<String, u32>>(paste_apps_json)
    {
        let mut matched_count = 0u32;
        for (app_key, count) in map {
            if app_key == active || app_key.contains(active) || active.contains(&app_key) {
                matched_count = matched_count.saturating_add(count);
            }
        }
        if matched_count > 0 {
            let app_boost = ((f64::from(matched_count) + 1.0).ln() * 90.0)
                .round()
                .min(180.0) as i64;
            boost += app_boost;
        }
    }
    boost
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

fn merge_ranges(mut ranges: Vec<Range<usize>>, max_ranges: usize) -> Vec<Range<usize>> {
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
fn match_case_insensitive_prefix(slice: &str, needle_lower_chars: &[char]) -> Option<usize> {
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
fn find_first_case_insensitive_range(haystack: &str, needle: &str) -> Option<Range<usize>> {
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
fn collect_case_insensitive_ranges(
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

fn find_case_insensitive_snippet(haystack: &str, needle_lower: &str) -> Option<String> {
    let first = find_first_case_insensitive_range(haystack, needle_lower)?;
    Some(extract_byte_window_snippet(
        haystack,
        first.start,
        first.end,
    ))
}

fn extract_byte_window_snippet(text: &str, match_start: usize, match_end: usize) -> String {
    let before = text[..match_start]
        .chars()
        .rev()
        .take(24)
        .collect::<Vec<_>>();
    let prefix_truncated = text[..match_start].chars().rev().nth(24).is_some();
    let prefix: String = before.into_iter().rev().collect();

    let matched = &text[match_start..match_end];
    let after: String = text[match_end..].chars().take(36).collect();
    let suffix_truncated = text[match_end..].chars().nth(36).is_some();

    let mut out = String::new();
    if prefix_truncated {
        out.push('…');
    }
    out.push_str(prefix.trim_start());
    out.push_str(matched);
    out.push_str(after.trim_end());
    if suffix_truncated {
        out.push('…');
    }
    out.replace(['\r', '\n'], " ")
}

/// Columnar filter predicate shared by [`matches_filter_tab`] and the SoA [`crate::hot_index::HotIndex`].
pub const fn columns_match_filter_tab(
    kind: ClipKind,
    subtype: SmartSubtype,
    is_pinned: bool,
    tab: FilterTab,
) -> bool {
    match tab {
        FilterTab::All | FilterTab::Accounts => true,
        FilterTab::Text => matches!(kind, ClipKind::Text | ClipKind::RichText),
        FilterTab::Image => matches!(kind, ClipKind::Image),
        FilterTab::Code => matches!(
            subtype,
            SmartSubtype::Code | SmartSubtype::Json | SmartSubtype::Jwt
        ),
        FilterTab::Color => matches!(subtype, SmartSubtype::Color),
        FilterTab::Files => matches!(kind, ClipKind::Files),
        FilterTab::Favorites => is_pinned,
    }
}

/// Returns whether a clipboard summary satisfies the category predicate of `tab`.
pub fn matches_filter_tab(item: &ClipSummary, tab: FilterTab) -> bool {
    columns_match_filter_tab(item.kind, item.subtype, item.is_pinned, tab)
}

#[cfg(test)]
mod tests {
    use cbx_model::ClipItemId;

    use super::*;

    fn sample_candidate(id: i64, preview: &str, full: &str, pinyin: &str) -> SearchCandidate {
        SearchCandidate {
            summary: ClipSummary {
                id: ClipItemId(id),
                content_hash: format!("h{id}"),
                kind: ClipKind::Text,
                subtype: SmartSubtype::Plain,
                detected_lang: None,
                preview_text: preview.to_owned(),
                alias: String::new(),
                ocr_text: String::new(),
                thumb_ref: None,
                source_app_name: Some("Editor".to_owned()),
                is_pinned: false,
                pin_order: None,
                group_id: None,
                use_count: 1,
                byte_size: full.len() as u64,
                meta_json: "{}".to_owned(),
                created_at_ms: id,
                updated_at_ms: id,
                sync_uuid: String::new(),
                derived_text: None,
                has_native_formats: false,
                tags: Vec::new(),
                match_snippet: None,
            },
            search_text: full.to_owned(),
            pinyin_index: pinyin.to_owned(),
            paste_count: 0,
            last_pasted_at_ms: None,
            paste_apps_json: "{}".to_owned(),
        }
    }

    #[test]
    fn parses_type_app_and_regex_queries() {
        let q1 = parse_query("type:image app:browser banner");
        assert_eq!(q1.type_filter, Some(FilterTab::Image));
        assert_eq!(q1.app_filter.as_deref(), Some("browser"));
        assert_eq!(q1.free_text, "banner");

        let q2 = parse_query("/^#[0-9a-fA-F]{6}$/");
        assert_eq!(q2.regex_pattern.as_deref(), Some("^#[0-9a-fA-F]{6}$"));
        assert!(q2.free_text.is_empty());

        for alias in [
            "type:favorites",
            "type:favorite",
            "type:fav",
            "type:star",
            "type:starred",
        ] {
            let q_fav = parse_query(alias);
            assert_eq!(q_fav.type_filter, Some(FilterTab::Favorites));
            assert!(q_fav.has_filters());
        }
        let q_tags = parse_query("tag:work tag:#Rust|go api");
        assert_eq!(
            q_tags.tag_filters,
            vec![
                vec!["work".to_owned()],
                vec!["rust".to_owned(), "go".to_owned()],
            ]
        );
        assert_eq!(q_tags.free_text, "api");
        assert!(q_tags.has_filters());

        assert!(!parse_query("   ").has_filters());
    }

    #[test]
    fn multi_tag_and_or_filtering_and_free_text_tag_recall_work_case_insensitively() {
        let mut c1 = sample_candidate(1, "deploy service", "deploy service", "");
        c1.summary.tags = vec!["Backend".to_owned(), "Rust".to_owned(), "work".to_owned()];

        let mut c2 = sample_candidate(2, "deploy gateway", "deploy gateway", "");
        c2.summary.tags = vec!["go".to_owned(), "work".to_owned()];

        let mut c3 = sample_candidate(3, "personal script", "personal script", "");
        c3.summary.tags = vec!["python".to_owned(), "work".to_owned()];

        let all = vec![c1.clone(), c2.clone(), c3];

        // `tag:work tag:rust|go` -> matches c1 (work & Rust) and c2 (work & go), excludes c3.
        let and_or = filter_and_rank_candidates(all.clone(), &parse_query("tag:work tag:rust|go"));
        let ids: Vec<i64> = and_or.iter().map(|s| s.id.0).collect();
        assert_eq!(ids, vec![2, 1]);

        // `tag:#Backend` strips `#` and matches `"Backend"` case-insensitively.
        let hash_prefix = filter_and_rank_candidates(all.clone(), &parse_query("tag:#backend"));
        assert_eq!(hash_prefix.len(), 1);
        assert_eq!(hash_prefix[0].id, ClipItemId(1));

        // Free-text keyword `"backend"` or `"#backend"` also recalls tagged items directly.
        let free_tag = filter_and_rank_candidates(all.clone(), &parse_query("backend"));
        assert_eq!(free_tag.len(), 1);
        assert_eq!(free_tag[0].id, ClipItemId(1));

        let free_hash_tag = filter_and_rank_candidates(all, &parse_query("#backend"));
        assert_eq!(free_hash_tag.len(), 1);
        assert_eq!(free_hash_tag[0].id, ClipItemId(1));
    }

    #[test]
    fn retains_pinyin_matches_and_deep_full_text_matches_beyond_240_chars() {
        let c_pinyin = sample_candidate(
            1,
            "跨平台离线剪贴板",
            "跨平台离线剪贴板",
            "kptlxjtb kuapingtailixianjiantieban",
        );
        let long_prefix = "a".repeat(320);
        let full_long = format!("{long_prefix} NEEDLE_DEEP_TOKEN_42 trailing context");
        let c_deep = sample_candidate(2, &long_prefix[..240], &full_long, "");
        let c_noise = sample_candidate(
            3,
            "completely unrelated line",
            "completely unrelated line",
            "",
        );

        // 1. Pinyin initials search must retain Chinese entry instead of dropping it.
        let res_py = filter_and_rank_candidates(
            vec![c_pinyin.clone(), c_noise.clone()],
            &parse_query("jtb"),
        );
        assert_eq!(res_py.len(), 1);
        assert_eq!(res_py[0].id, ClipItemId(1));

        // 2. Deep full-text search (>240 chars) must match and populate `match_snippet`.
        let res_deep = filter_and_rank_candidates(
            vec![c_deep.clone(), c_noise],
            &parse_query("needle_deep_token_42"),
        );
        assert_eq!(res_deep.len(), 1);
        assert_eq!(res_deep[0].id, ClipItemId(2));
        assert!(
            res_deep[0]
                .match_snippet
                .as_deref()
                .is_some_and(|s| s.contains("NEEDLE_DEEP_TOKEN_42"))
        );

        // 3. Regex search scans full `search_text`.
        let res_re = filter_and_rank_candidates(vec![c_deep], &parse_query("/DEEP_TOKEN_\\d+/"));
        assert_eq!(res_re.len(), 1);
    }

    #[test]
    fn highlight_ranges_respect_utf8_boundaries_and_merge_overlaps() {
        let text = "中文 Rust 剪贴板 RUST 测试";
        let ranges = highlight_match_ranges(text, "rust 剪贴");
        assert_eq!(ranges.len(), 3);
        for r in &ranges {
            assert!(text.is_char_boundary(r.start));
            assert!(text.is_char_boundary(r.end));
        }
        assert_eq!(&text[ranges[0].clone()], "Rust");
        assert_eq!(&text[ranges[1].clone()], "剪贴");
        assert_eq!(&text[ranges[2].clone()], "RUST");
    }

    #[test]
    fn regex_length_and_size_limits_block_dos_patterns() {
        let long_a = "a".repeat(MAX_REGEX_PATTERN_BYTES + 64);
        let cand = sample_candidate(1, &long_a, &long_a, "");

        // 1. Pattern exceeding 512 bytes must be rejected even though the text contains >512 'a's.
        let over_limit_raw = "a".repeat(MAX_REGEX_PATTERN_BYTES + 1);
        let over_limit_pat = format!("/{over_limit_raw}/");
        assert!(compile_safe_regex(&over_limit_raw).is_none());
        assert!(
            filter_and_rank_candidates(vec![cand.clone()], &parse_query(&over_limit_pat))
                .is_empty()
        );
        assert!(highlight_match_ranges(&long_a, &over_limit_pat).is_empty());

        // 2. Massive repetition exceeding RegexBuilder size_limit(256 KiB) must be rejected safely.
        assert!(compile_safe_regex("a{100000}").is_none());
        let huge_repeat_pat = "/a{100000}/";
        assert!(
            filter_and_rank_candidates(vec![cand.clone()], &parse_query(huge_repeat_pat))
                .is_empty()
        );
        assert!(highlight_match_ranges(&long_a, huge_repeat_pat).is_empty());

        // 3. Valid bounded regex still matches as expected.
        let valid = filter_and_rank_candidates(vec![cand], &parse_query("/a{4}/"));
        assert_eq!(valid.len(), 1);
    }

    #[test]
    fn streaming_snippet_and_highlight_cap_bound_repetitive_matches() {
        let repeated = "ab ".repeat(1_000);
        let text_ranges = highlight_match_ranges(&repeated, "ab");
        assert_eq!(text_ranges.len(), MAX_HIGHLIGHT_RANGES);
        for pair in text_ranges.windows(2) {
            assert!(pair[0].end <= pair[1].start);
        }
        for r in &text_ranges {
            assert!(repeated.is_char_boundary(r.start));
            assert!(repeated.is_char_boundary(r.end));
            assert_eq!(&repeated[r.clone()], "ab");
        }

        let regex_ranges = highlight_match_ranges(&repeated, "/ab/");
        assert_eq!(regex_ranges.len(), MAX_HIGHLIGHT_RANGES);

        // Streaming snippet scanner locates Unicode case-insensitive match deep in text.
        let deep_unicode = format!("{}Привет Мир trailing text", "x".repeat(400));
        let snippet = find_case_insensitive_snippet(&deep_unicode, "привет");
        assert!(snippet.as_deref().is_some_and(|s| s.contains("Привет")));
    }

    #[test]
    fn counterexample_derived_text_matches_keyword_regex_fuzzy_and_hot_index_with_snippet() {
        let mut c_derived = sample_candidate(
            10,
            "raw_obfuscated_payload_001",
            "raw_obfuscated_payload_001",
            "",
        );
        c_derived.summary.derived_text =
            Some("Normalized OrderId=ORD-98421 Customer=AliceSmith".to_owned());

        let c_other = sample_candidate(11, "ordinary_clip_row", "ordinary_clip_row", "");

        // 1. Keyword search hits `derived_text` and extracts `match_snippet` from `derived_text`.
        let kw_hits = filter_and_rank_candidates(
            vec![c_derived.clone(), c_other.clone()],
            &parse_query("ord-98421"),
        );
        assert_eq!(kw_hits.len(), 1);
        assert_eq!(kw_hits[0].id, ClipItemId(10));
        assert!(
            kw_hits[0]
                .match_snippet
                .as_deref()
                .is_some_and(|s| s.contains("ORD-98421"))
        );

        // 2. Regex search falls through `search_text` to `derived_text` and populates `match_snippet`.
        let re_hits = filter_and_rank_candidates(
            vec![c_derived.clone(), c_other.clone()],
            &parse_query("/ORD-\\d{5}/"),
        );
        assert_eq!(re_hits.len(), 1);
        assert_eq!(re_hits[0].id, ClipItemId(10));
        assert!(
            re_hits[0]
                .match_snippet
                .as_deref()
                .is_some_and(|s| s.contains("ORD-98421"))
        );

        // 3. Fuzzy subsequence search over `haystack` hits `derived_text` (`"alicesmith"` -> `"alcsmth"`).
        let fuzzy_hits = filter_and_rank_candidates(
            vec![c_derived.clone(), c_other.clone()],
            &parse_query("alcsmth"),
        );
        assert_eq!(fuzzy_hits.len(), 1);
        assert_eq!(fuzzy_hits[0].id, ClipItemId(10));

        // 4. End-to-end `HotIndex::query` (with `char_masks` prefilter active) recalls `derived_text`.
        let hot = crate::HotIndex::from_candidates(vec![c_derived, c_other], 2, 16);
        let hot_kw = hot.query(
            FilterTab::All,
            None,
            "alicesmith",
            false,
            SearchContext::default(),
            10,
        );
        assert_eq!(hot_kw.len(), 1);
        assert_eq!(hot_kw[0].id, ClipItemId(10));

        let hot_re = hot.query(
            FilterTab::All,
            None,
            "/Customer=[A-Za-z]+/",
            false,
            SearchContext::default(),
            10,
        );
        assert_eq!(hot_re.len(), 1);
        assert_eq!(hot_re[0].id, ClipItemId(10));
    }

    #[test]
    fn proptest_hot_index_derived_text_recalls_every_alphanumeric_token_and_regex()
    -> Result<(), Box<dyn std::error::Error>> {
        use proptest::test_runner::{Config, TestCaseError, TestRunner};

        let mut cfg = Config::with_cases(48);
        cfg.failure_persistence = None;
        let mut runner = TestRunner::new(cfg);

        runner
            .run(
                &(
                    "[a-zA-Z0-9]{4,18}",
                    "[a-zA-Z0-9 ]{0,20}",
                    "[a-zA-Z0-9 ]{0,20}",
                ),
                |(needle, prefix, suffix)| {
                    let mut target = sample_candidate(1, "unrelated_raw", "unrelated_raw", "");
                    let derived = format!("{prefix} {needle} {suffix}");
                    target.summary.derived_text = Some(derived);
                    let noise = sample_candidate(2, "zzz_empty", "zzz_empty", "");

                    let hot = crate::HotIndex::from_candidates(vec![target, noise], 2, 16);
                    let kw_res = hot.query(
                        FilterTab::All,
                        None,
                        &needle.to_lowercase(),
                        false,
                        SearchContext::default(),
                        10,
                    );
                    if !kw_res.iter().any(|s| s.id == ClipItemId(1)) {
                        return Err(TestCaseError::fail(format!(
                            "HotIndex keyword search missed derived_text token `{needle}`"
                        )));
                    }

                    let re_query = format!("/{needle}/");
                    let re_res = hot.query(
                        FilterTab::All,
                        None,
                        &re_query,
                        false,
                        SearchContext::default(),
                        10,
                    );
                    if !re_res.iter().any(|s| s.id == ClipItemId(1)) {
                        return Err(TestCaseError::fail(format!(
                            "HotIndex regex search missed derived_text pattern `{re_query}`"
                        )));
                    }
                    Ok(())
                },
            )
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        Ok(())
    }
}
