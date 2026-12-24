use cbx_content::MAX_REGEX_PATTERN_BYTES;
use cbx_content::query::{MAX_HIGHLIGHT_RANGES, highlight_match_ranges, parse_query};
use cbx_domain::ClipItemId;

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
    let res_py =
        filter_and_rank_candidates(vec![c_pinyin.clone(), c_noise.clone()], &parse_query("jtb"));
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
        filter_and_rank_candidates(vec![cand.clone()], &parse_query(&over_limit_pat)).is_empty()
    );
    assert!(highlight_match_ranges(&long_a, &over_limit_pat).is_empty());

    // 2. Massive repetition exceeding RegexBuilder size_limit(256 KiB) must be rejected safely.
    assert!(compile_safe_regex("a{100000}").is_none());
    let huge_repeat_pat = "/a{100000}/";
    assert!(
        filter_and_rank_candidates(vec![cand.clone()], &parse_query(huge_repeat_pat)).is_empty()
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
