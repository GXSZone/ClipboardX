//! Multi-dimensional query parsing, bounded regex evaluation, hybrid frecency and
//! foreground-application ranking fusion, and streaming UTF-8 highlight range extraction.

use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{ClipKind, ClipSummary, FilterTab, SmartSubtype};
use cbx_storage::SearchCandidate;
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use regex::{Regex, RegexBuilder};

use crate::search_match::{
    all_tokens_ascii_subsequence_ci, compute_active_app_boost_fast, contains_ci, eq_ci,
    exact_or_prefix_bonus_ci,
};

/// Maximum UTF-8 byte length permitted for user-supplied `/regex/` search patterns.
pub const MAX_REGEX_PATTERN_BYTES: usize = 512;
const MAX_REGEX_SIZE_LIMIT: usize = 256 * 1024;
/// Maximum number of highlight ranges emitted for a single text entry to prevent UI layout stalls.
pub const MAX_HIGHLIGHT_RANGES: usize = 256;

pub(crate) fn compile_safe_regex_result(pattern: &str) -> Result<Regex, String> {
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

pub(crate) fn compile_safe_regex(pattern: &str) -> Option<Regex> {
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

#[derive(Clone, Copy)]
enum SnippetSource<'a> {
    None,
    RegexSearch(usize, usize),
    RegexDerived(usize, usize),
    DeepToken(&'a str),
    DerivedToken(&'a str),
    OcrToken(&'a str),
}

struct ScoredCandidateRef<'a> {
    score: i64,
    cand: &'a SearchCandidate,
    snippet: SnippetSource<'a>,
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
    let refs: Vec<&SearchCandidate> = candidates.iter().collect();
    filter_and_rank_candidate_refs_top_k(&refs, parsed, ctx, usize::MAX)
}

/// Zero-copy borrowed Top-K search ranker avoiding intermediate `SearchCandidate` clones,
/// per-row `.to_lowercase()` allocations, `format!` haystack allocations, and `serde_json`
/// `HashMap` allocations in the hot scoring loop.
///
/// Only the winning `<= limit` summaries are cloned and hydrated with `match_snippet`.
pub fn filter_and_rank_candidate_refs_top_k(
    candidates: &[&SearchCandidate],
    parsed: &ParsedQuery,
    ctx: SearchContext<'_>,
    limit: usize,
) -> Vec<ClipSummary> {
    if limit == 0 || candidates.is_empty() {
        return Vec::new();
    }

    let regex = parsed.regex_pattern.as_deref().and_then(compile_safe_regex);
    if parsed.regex_pattern.is_some() && regex.is_none() {
        return Vec::new();
    }

    let app_filter_lower = parsed.app_filter.as_deref();
    let app_filter_ascii = app_filter_lower.is_some_and(str::is_ascii);
    let mut scratch = String::with_capacity(256);

    let mut filtered: Vec<(&SearchCandidate, SnippetSource<'_>)> =
        Vec::with_capacity(candidates.len().min(256));

    for &cand in candidates {
        if let Some(tab) = parsed.type_filter
            && !matches_filter_tab(&cand.summary, tab)
        {
            continue;
        }
        if let Some(app_sub) = app_filter_lower {
            let matches_app = cand
                .summary
                .source_app_name
                .as_deref()
                .is_some_and(|name| contains_ci(name, app_sub, app_filter_ascii, &mut scratch));
            if !matches_app {
                continue;
            }
        }
        if !parsed.tag_filters.is_empty()
            && !tags_match_filter_groups(&cand.summary.tags, &parsed.tag_filters)
        {
            continue;
        }
        if let Some(re) = &regex {
            if re.is_match(&cand.summary.alias)
                || re.is_match(&cand.summary.preview_text)
                || re.is_match(&cand.summary.ocr_text)
            {
                filtered.push((cand, SnippetSource::None));
                continue;
            }
            if let Some(mat) = re.find(&cand.search_text) {
                filtered.push((cand, SnippetSource::RegexSearch(mat.start(), mat.end())));
                continue;
            }
            if let Some(derived) = cand.summary.derived_text.as_deref()
                && let Some(mat) = re.find(derived)
            {
                filtered.push((cand, SnippetSource::RegexDerived(mat.start(), mat.end())));
                continue;
            }
            continue;
        }
        filtered.push((cand, SnippetSource::None));
    }

    if filtered.is_empty() {
        return Vec::new();
    }

    if parsed.free_text.is_empty() {
        let cmp = |a: &(&SearchCandidate, SnippetSource<'_>),
                   b: &(&SearchCandidate, SnippetSource<'_>)| {
            compare_pin_order(&a.0.summary, &b.0.summary)
                .then_with(|| b.0.summary.updated_at_ms.cmp(&a.0.summary.updated_at_ms))
                .then_with(|| b.0.summary.id.0.cmp(&a.0.summary.id.0))
        };
        if filtered.len() > limit {
            filtered.select_nth_unstable_by(limit, cmp);
            filtered.truncate(limit);
        }
        filtered.sort_unstable_by(cmp);
        return filtered
            .into_iter()
            .map(|(cand, snippet)| materialize_summary(cand, snippet))
            .collect();
    }

    let query_lower = parsed.free_text.trim().to_lowercase();
    let query_is_ascii = query_lower.is_ascii();
    let q_tag = query_lower.trim_start_matches('#');
    let q_tag_is_ascii = q_tag.is_ascii();
    let tokens_lower: Vec<(&str, bool)> = query_lower
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| (t, t.is_ascii()))
        .collect();
    let active_app_lower = ctx
        .active_app
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let active_app_ascii = active_app_lower.as_deref().is_some_and(str::is_ascii);

    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::new(
        &parsed.free_text,
        CaseMatching::Ignore,
        Normalization::Smart,
        AtomKind::Fuzzy,
    );
    let min_fuzzy_only_score = (parsed.free_text.chars().count() as i64 * 18).max(32);
    // Compute a tight, mathematically sound upper bound on `nucleo` Pattern::score for this
    // exact query by scoring a synthetic perfect word-boundary self-match (" <query>").
    let mut utf32_buf = Vec::new();
    let mut perfect_probe = String::with_capacity(parsed.free_text.len() + 2);
    perfect_probe.push(' ');
    perfect_probe.push_str(&parsed.free_text);
    let self_perfect_score = pattern
        .score(Utf32Str::new(&perfect_probe, &mut utf32_buf), &mut matcher)
        .map(i64::from)
        .unwrap_or(128);
    // Add generous safety margin (+64) covering case-exact / delimiter bonus edge cases.
    let max_fuzzy_upper = self_perfect_score.saturating_add(64);

    struct DirectPending<'a> {
        det_score: i64,
        cand: &'a SearchCandidate,
        snippet: SnippetSource<'a>,
    }

    let mut direct_pending: Vec<DirectPending<'_>> = Vec::with_capacity(filtered.len().min(256));
    let mut fuzzy_fallback: Vec<&SearchCandidate> = Vec::new();
    let mut pinned_direct_count = 0usize;

    for (cand, _) in filtered {
        let alias_raw = cand.summary.alias.trim();
        let preview_raw = cand.summary.preview_text.as_str();
        let full_raw = cand.search_text.as_str();
        let title_raw = extract_title_line(full_raw, preview_raw);
        let title_eq_preview = title_raw == preview_raw;
        let full_eq_preview = full_raw.len() == preview_raw.len() && full_raw == preview_raw;
        let derived_raw = cand.summary.derived_text.as_deref().unwrap_or("");
        let pinyin_raw = cand.pinyin_index.as_str();
        let ocr_raw = cand.summary.ocr_text.as_str();
        let app_raw = cand.summary.source_app_name.as_deref().unwrap_or("");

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

        for &(tok, tok_ascii) in &tokens_lower {
            let tag_tok = tok.trim_start_matches('#');
            let tag_ascii = tok_ascii;
            let hit_alias =
                !alias_raw.is_empty() && contains_ci(alias_raw, tok, tok_ascii, &mut scratch);
            let hit_tag = !tag_tok.is_empty()
                && !cand.summary.tags.is_empty()
                && cand
                    .summary
                    .tags
                    .iter()
                    .any(|t| contains_ci(t, tag_tok, tag_ascii, &mut scratch));
            let hit_preview = contains_ci(preview_raw, tok, tok_ascii, &mut scratch);
            let hit_title = if title_eq_preview {
                hit_preview
            } else {
                !title_raw.is_empty() && contains_ci(title_raw, tok, tok_ascii, &mut scratch)
            };
            let hit_full = if hit_preview || full_eq_preview {
                hit_preview
            } else {
                contains_ci(full_raw, tok, tok_ascii, &mut scratch)
            };
            let hit_derived =
                !derived_raw.is_empty() && contains_ci(derived_raw, tok, tok_ascii, &mut scratch);
            let hit_pinyin =
                !pinyin_raw.is_empty() && contains_ci(pinyin_raw, tok, tok_ascii, &mut scratch);
            let hit_ocr = !ocr_raw.is_empty() && contains_ci(ocr_raw, tok, tok_ascii, &mut scratch);
            let hit_app = !app_raw.is_empty() && contains_ci(app_raw, tok, tok_ascii, &mut scratch);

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
                    deep_token = Some(tok);
                }
            }
            if hit_derived {
                any_derived = true;
                if !hit_preview && !hit_full && derived_token.is_none() {
                    derived_token = Some(tok);
                }
            }
            any_pinyin |= hit_pinyin;
            any_ocr |= hit_ocr;
            any_app |= hit_app;
        }

        if !all_tokens_direct {
            fuzzy_fallback.push(cand);
            continue;
        }

        let mut snippet = SnippetSource::None;
        let mut det = 0i64;
        // Field priority: alias > title > tags > body / derived_text > pinyin > OCR.
        if any_alias {
            det += 2_800;
            det += exact_or_prefix_bonus_ci(
                alias_raw,
                &query_lower,
                query_is_ascii,
                900,
                500,
                &mut scratch,
            );
        }
        if any_title {
            det += 1_500;
            det += exact_or_prefix_bonus_ci(
                title_raw,
                &query_lower,
                query_is_ascii,
                500,
                320,
                &mut scratch,
            );
        }
        if any_tag {
            det += 1_250;
            if !q_tag.is_empty()
                && cand
                    .summary
                    .tags
                    .iter()
                    .any(|t| eq_ci(t, q_tag, q_tag_is_ascii, &mut scratch))
            {
                det += 400;
            }
        }
        if any_preview {
            det += 900;
            det += exact_or_prefix_bonus_ci(
                preview_raw,
                &query_lower,
                query_is_ascii,
                260,
                180,
                &mut scratch,
            );
        } else if any_deep {
            det += 720;
            if let Some(tok) = deep_token {
                snippet = SnippetSource::DeepToken(tok);
            }
        }
        if any_derived {
            det += 760;
            det += exact_or_prefix_bonus_ci(
                derived_raw,
                &query_lower,
                query_is_ascii,
                220,
                150,
                &mut scratch,
            );
            if !any_preview
                && matches!(snippet, SnippetSource::None)
                && cand.summary.derived_text.is_some()
            {
                let snippet_tok = derived_token
                    .or_else(|| tokens_lower.first().map(|(t, _)| *t))
                    .unwrap_or("");
                if !snippet_tok.is_empty() {
                    snippet = SnippetSource::DerivedToken(snippet_tok);
                }
            }
        }
        if any_pinyin {
            det += 680;
            det += exact_or_prefix_bonus_ci(
                pinyin_raw,
                &query_lower,
                query_is_ascii,
                200,
                140,
                &mut scratch,
            );
        }
        if any_ocr {
            det += 520;
            det += exact_or_prefix_bonus_ci(
                ocr_raw,
                &query_lower,
                query_is_ascii,
                160,
                100,
                &mut scratch,
            );
            if !any_preview
                && matches!(snippet, SnippetSource::None)
                && let Some((tok, _)) = tokens_lower.first()
            {
                snippet = SnippetSource::OcrToken(tok);
            }
        }
        if any_app {
            det += 360;
        }

        let frecency_boost = compute_frecency_boost(
            cand.paste_count,
            cand.summary.use_count,
            cand.last_pasted_at_ms.unwrap_or(cand.summary.updated_at_ms),
            ctx.now_ms,
        );
        let app_context_boost = compute_active_app_boost_fast(
            active_app_lower.as_deref(),
            active_app_ascii,
            app_raw,
            &cand.paste_apps_json,
            &mut scratch,
        );
        if cand.summary.pin_order.is_some() {
            pinned_direct_count += 1;
        }
        direct_pending.push(DirectPending {
            det_score: det + frecency_boost + app_context_boost,
            cand,
            snippet,
        });
    }

    // Exact branch-and-bound Top-K threshold: compute the K-th highest deterministic lower bound
    // among non-pinned direct matches so rows whose `det_score + max_fuzzy_upper` falls strictly
    // below the threshold skip `nucleo` DP with mathematically identical Top-K results.
    let non_pinned_slots = limit.saturating_sub(pinned_direct_count);
    let non_pinned_direct_count = direct_pending.len().saturating_sub(pinned_direct_count);
    let prune_cutoff: Option<i64> =
        if limit < usize::MAX && non_pinned_slots > 0 && non_pinned_direct_count > non_pinned_slots
        {
            let mut non_pinned_scores: Vec<i64> = direct_pending
                .iter()
                .filter(|d| d.cand.summary.pin_order.is_none())
                .map(|d| d.det_score)
                .collect();
            let kth = non_pinned_slots - 1;
            let (_, pivot, _) = non_pinned_scores.select_nth_unstable_by(kth, |a, b| b.cmp(a));
            Some(*pivot)
        } else if limit < usize::MAX && non_pinned_slots == 0 {
            Some(i64::MAX / 2)
        } else {
            None
        };

    let mut haystack_buf = String::with_capacity(512);
    let mut scored: Vec<ScoredCandidateRef<'_>> =
        Vec::with_capacity(direct_pending.len().min(limit.saturating_mul(2).max(64)));

    for item in direct_pending {
        let is_favorite = item.cand.summary.pin_order.is_some();
        if !is_favorite
            && let Some(cutoff) = prune_cutoff
            && item.det_score.saturating_add(max_fuzzy_upper) < cutoff
        {
            continue;
        }
        write_fuzzy_haystack_into(item.cand, &mut haystack_buf);
        let fuzzy_score = pattern
            .score(Utf32Str::new(&haystack_buf, &mut utf32_buf), &mut matcher)
            .map(i64::from)
            .unwrap_or(80);
        scored.push(ScoredCandidateRef {
            score: item.det_score + fuzzy_score,
            cand: item.cand,
            snippet: item.snippet,
        });
    }

    // Non-direct fuzzy fallback rows can only beat `prune_cutoff` if pinned or if their maximum
    // possible fuzzy + frecency + app boost reaches `prune_cutoff`.
    // Frecency can reach 180*ln(u32::MAX+1) and app-context boost up to 55+180; the previous
    // fixed +1200 bound undercounted high paste_count candidates and pruned valid Top-K hits.
    let max_frecency_upper = ((f64::from(u32::MAX) + 1.0).ln() * 180.0).ceil() as i64;
    let max_non_direct_total = max_fuzzy_upper
        .saturating_add(max_frecency_upper)
        .saturating_add(235);
    let can_ascii_subseq_prefilter = query_is_ascii
        && !parsed.free_text.contains('|')
        && !parsed.free_text.contains('!')
        && !parsed.free_text.contains('\\');
    for cand in fuzzy_fallback {
        let is_favorite = cand.summary.pin_order.is_some();
        if !is_favorite
            && let Some(cutoff) = prune_cutoff
            && max_non_direct_total < cutoff
        {
            continue;
        }
        write_fuzzy_haystack_into(cand, &mut haystack_buf);
        if can_ascii_subseq_prefilter
            && haystack_buf.is_ascii()
            && !all_tokens_ascii_subsequence_ci(haystack_buf.as_bytes(), &tokens_lower)
        {
            continue;
        }
        let Some(fs) = pattern
            .score(Utf32Str::new(&haystack_buf, &mut utf32_buf), &mut matcher)
            .map(i64::from)
        else {
            continue;
        };
        if fs < min_fuzzy_only_score {
            continue;
        }
        let app_raw = cand.summary.source_app_name.as_deref().unwrap_or("");
        let frecency_boost = compute_frecency_boost(
            cand.paste_count,
            cand.summary.use_count,
            cand.last_pasted_at_ms.unwrap_or(cand.summary.updated_at_ms),
            ctx.now_ms,
        );
        let app_context_boost = compute_active_app_boost_fast(
            active_app_lower.as_deref(),
            active_app_ascii,
            app_raw,
            &cand.paste_apps_json,
            &mut scratch,
        );
        scored.push(ScoredCandidateRef {
            score: fs + frecency_boost + app_context_boost,
            cand,
            snippet: SnippetSource::None,
        });
    }

    let cmp = |a: &ScoredCandidateRef<'_>, b: &ScoredCandidateRef<'_>| {
        compare_pin_order(&a.cand.summary, &b.cand.summary)
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| {
                b.cand
                    .summary
                    .updated_at_ms
                    .cmp(&a.cand.summary.updated_at_ms)
            })
            .then_with(|| b.cand.summary.id.0.cmp(&a.cand.summary.id.0))
    };

    if scored.len() > limit {
        scored.select_nth_unstable_by(limit, cmp);
        scored.truncate(limit);
    }
    scored.sort_unstable_by(cmp);

    scored
        .into_iter()
        .map(|entry| materialize_summary(entry.cand, entry.snippet))
        .collect()
}

fn materialize_summary(cand: &SearchCandidate, snippet: SnippetSource<'_>) -> ClipSummary {
    let mut summary = cand.summary.clone();
    summary.match_snippet = match snippet {
        SnippetSource::None => None,
        SnippetSource::RegexSearch(start, end) => {
            Some(extract_byte_window_snippet(&cand.search_text, start, end))
        }
        SnippetSource::RegexDerived(start, end) => cand
            .summary
            .derived_text
            .as_deref()
            .map(|d| extract_byte_window_snippet(d, start, end)),
        SnippetSource::DeepToken(tok) => find_case_insensitive_snippet(&cand.search_text, tok),
        SnippetSource::DerivedToken(tok) => cand
            .summary
            .derived_text
            .as_deref()
            .and_then(|d| find_case_insensitive_snippet(d, tok)),
        SnippetSource::OcrToken(tok) => find_case_insensitive_snippet(&cand.summary.ocr_text, tok),
    };
    summary
}

/// Appends the fuzzy-searchable fields of `cand` into reusable `out`, avoiding per-row `format!`.
pub(crate) fn write_fuzzy_haystack_into(cand: &SearchCandidate, out: &mut String) {
    out.clear();
    let push_part = |buf: &mut String, part: &str| {
        if !part.is_empty() {
            if !buf.is_empty() {
                buf.push(' ');
            }
            buf.push_str(part);
        }
    };
    push_part(out, &cand.summary.alias);
    push_part(out, &cand.summary.preview_text);
    if let Some(dt) = cand.summary.derived_text.as_deref() {
        push_part(out, dt);
    }
    push_part(out, &cand.pinyin_index);
    push_part(out, &cand.summary.ocr_text);
    if let Some(app) = cand.summary.source_app_name.as_deref() {
        push_part(out, app);
    }
    for tag in &cand.summary.tags {
        push_part(out, tag);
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
    is_favorite: bool,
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
        FilterTab::Favorites => is_favorite,
    }
}

/// Returns whether a clipboard summary satisfies the category predicate of `tab`.
pub fn matches_filter_tab(item: &ClipSummary, tab: FilterTab) -> bool {
    columns_match_filter_tab(item.kind, item.subtype, item.is_favorite, tab)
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
                is_favorite: false,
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
