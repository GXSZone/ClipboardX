use proptest::prelude::*;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_candidate(id: i64, text: &str, ts: i64) -> SearchCandidate {
    SearchCandidate {
        summary: ClipSummary {
            id: ClipItemId(id),
            content_hash: format!("hash_{id}"),
            kind: ClipKind::Text,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            preview_text: text.to_owned(),
            alias: String::new(),
            ocr_text: String::new(),
            thumb_ref: None,
            source_app_name: Some("Editor".to_owned()),
            is_favorite: false,
            pin_order: None,
            group_id: None,
            use_count: 1,
            byte_size: text.len() as u64,
            meta_json: "{}".to_owned(),
            created_at_ms: ts,
            updated_at_ms: ts,
            sync_uuid: String::new(),
            derived_text: None,
            has_native_formats: false,
            tags: Vec::new(),
            match_snippet: None,
        },
        search_text: text.to_owned(),
        pinyin_index: String::new(),
        paste_count: 0,
        last_pasted_at_ms: None,
        paste_apps_json: "{}".to_owned(),
    }
}

#[test]
fn timeline_rank_cache_rebuilds_after_protected_item_eviction() -> TestResult {
    let mut hot = HotIndex::new(1);
    let mut grouped = make_candidate(1, "grouped", 100);
    grouped.summary.group_id = Some(GroupId(1));
    let mut favorite = make_candidate(2, "favorite", 300);
    favorite.summary.is_favorite = true;
    hot.upsert(grouped);
    hot.upsert(favorite);

    assert_eq!(
        hot.locate_timeline_index(ClipItemId(2), FilterTab::All, false),
        Some(0)
    );
    assert_eq!(
        hot.locate_timeline_index(ClipItemId(1), FilterTab::All, false),
        Some(1)
    );
    assert!(hot.update_group(ClipItemId(1), None));
    assert!(!hot.contains(ClipItemId(1)));
    assert_eq!(
        hot.locate_timeline_index(ClipItemId(2), FilterTab::All, false),
        Some(0)
    );
    hot.validate_invariants()?;
    Ok(())
}

#[test]
fn evicts_oldest_ordinary_entries_while_preserving_pinned_favorited_and_grouped() -> TestResult {
    let mut hot = HotIndex::new(3);

    let mut fav = make_candidate(1, "fav", 10);
    fav.summary.is_favorite = true;

    let mut top_pin = make_candidate(2, "top-pin", 20);
    top_pin.summary.pin_order = Some(1);

    let mut grouped = make_candidate(3, "grouped", 30);
    grouped.summary.group_id = Some(GroupId(1));

    let old_plain = make_candidate(4, "old-plain", 40);
    let new_plain = make_candidate(5, "new-plain", 50);

    for c in [fav, top_pin, grouped, old_plain, new_plain] {
        hot.upsert(c);
    }
    hot.set_total_db_count(5);

    assert_eq!(hot.len(), 3);
    assert!(hot.contains(ClipItemId(1)));
    assert!(hot.contains(ClipItemId(2)));
    assert!(hot.contains(ClipItemId(3)));
    assert!(!hot.contains(ClipItemId(4)));
    assert!(!hot.contains(ClipItemId(5)));
    assert!(!hot.is_complete_mirror());
    hot.validate_invariants()?;

    assert!(hot.update_favorite(ClipItemId(1), false));
    hot.upsert(make_candidate(6, "fresh-plain", 60));
    assert_eq!(hot.len(), 3);
    assert!(!hot.contains(ClipItemId(1)));
    assert!(hot.contains(ClipItemId(6)));
    hot.validate_invariants()?;

    // Tagging item 6 protects it from soft-cap eviction; clearing tags evicts it once overflowed.
    assert!(hot.update_tags(ClipItemId(6), vec!["Backend".to_owned()]));
    hot.upsert(make_candidate(7, "newer-plain-7", 70));
    hot.upsert(make_candidate(8, "newer-plain-8", 80));
    assert!(hot.contains(ClipItemId(6)));
    let tag_hits = hot.query(
        FilterTab::All,
        None,
        "tag:#backend",
        false,
        SearchContext::default(),
        10,
    );
    assert_eq!(tag_hits.len(), 1);
    assert_eq!(tag_hits[0].id, ClipItemId(6));
    assert!(hot.update_tags(ClipItemId(6), Vec::new()));
    hot.upsert(make_candidate(9, "newest-plain-9", 90));
    assert!(!hot.contains(ClipItemId(6)));
    hot.validate_invariants()?;

    Ok(())
}

#[test]
fn fast_soa_query_orders_top_pinned_first_and_respects_favorite_hiding() -> TestResult {
    let mut c1 = make_candidate(1, "older plain", 100);
    c1.summary.subtype = SmartSubtype::Code;
    let mut c2 = make_candidate(2, "favorite code", 200);
    c2.summary.is_favorite = true;
    c2.summary.subtype = SmartSubtype::Code;
    let c3 = make_candidate(3, "newest plain", 300);
    let mut c4 = make_candidate(4, "pinned top", 50);
    c4.summary.pin_order = Some(1);

    let hot = HotIndex::from_candidates(vec![c1, c2, c3, c4], 4, 10);
    assert!(hot.is_complete_mirror());
    hot.validate_invariants()?;

    let all_hidden = hot.query(FilterTab::All, None, "", true, SearchContext::default(), 10);
    let ids: Vec<i64> = all_hidden.iter().map(|s| s.id.0).collect();
    assert_eq!(ids, vec![4, 3, 1]);

    let code_all = hot.query(
        FilterTab::Code,
        None,
        "",
        true,
        SearchContext::default(),
        10,
    );
    let code_ids: Vec<i64> = code_all.iter().map(|s| s.id.0).collect();
    assert_eq!(code_ids, vec![2, 1]);

    let searched = hot.query(
        FilterTab::All,
        None,
        "favorite",
        true,
        SearchContext::default(),
        10,
    );
    assert_eq!(searched.len(), 1);
    assert_eq!(searched[0].id, ClipItemId(2));

    Ok(())
}

#[test]
fn char_mask_saturates_alpha_bits_for_non_ascii_diacritics_and_handles_negation_or_syntax() {
    let eclair = make_candidate(1, "Éclair Café 2026", 100);
    let mask = compute_haystack_char_mask(&eclair);
    assert_eq!(mask & ALL_ASCII_ALNUM_MASK, ALL_ASCII_ALNUM_MASK);
    let req = compute_query_required_mask("eclair 2026");
    assert_eq!(mask & req, req);

    assert_eq!(compute_query_required_mask("alpha | beta"), 0);
    let neg_req = compute_query_required_mask("rust !python");
    let rust_only = compute_query_required_mask("rust");
    assert_eq!(neg_req, rust_only);
}

#[test]
fn invariant_checker_rejects_duplicate_and_out_of_bounds_slots() {
    let mut hot = HotIndex::from_candidates(
        vec![make_candidate(1, "x", 0), make_candidate(2, "y", 0)],
        2,
        2,
    );
    hot.sorted_slots = vec![1, 1];
    assert!(hot.validate_invariants().is_err());
    hot.sorted_slots = vec![1, 2];
    assert!(hot.validate_invariants().is_err());
}

proptest! {
    #[test]
    fn bulk_delete_matches_single_removals_with_duplicate_and_missing_ids(
        ids in prop::collection::vec(0i64..64, 0..90)
    ) {
        let rows = (0..48).map(|i| make_candidate(i, "same", i % 4)).collect();
        let mut bulk = HotIndex::from_candidates(rows, 48, 48);
        let mut single = bulk.clone();
        let ids: Vec<_> = ids.into_iter().map(ClipItemId).collect();
        for &id in &ids {
            single.remove(id);
        }
        bulk.remove_many(&ids);
        prop_assert!(bulk.validate_invariants().is_ok());
        let query = |hot: &HotIndex| hot.query(FilterTab::All, None, "", false, SearchContext::default(), 48);
        prop_assert_eq!(query(&bulk), query(&single));
    }

    #[test]
    fn char_mask_prefilter_produces_identical_results_to_unfiltered_brute_force(
        entries in prop::collection::vec(
            (
                "[A-Za-z0-9 _\\-./:ÉéÄäÖöÜüñøПривет剪贴板]{1,40}",
                "[A-Za-z0-9 _\\-Éé]{0,16}",
                "[a-z0-9 ]{0,16}",
                "[A-Za-z0-9]{0,12}",
            ),
            1..32
        ),
        query in "[A-Za-z0-9 !|/_:\\-Éé剪]{0,24}",
        limit in 1usize..25,
    ) {
        let mut candidates = Vec::with_capacity(entries.len());
        for (idx, (body, alias, pinyin, ocr)) in entries.into_iter().enumerate() {
            let mut cand = make_candidate((idx + 1) as i64, &body, (idx as i64 + 1) * 100);
            cand.summary.alias = alias;
            cand.pinyin_index = pinyin;
            cand.summary.ocr_text = ocr;
            candidates.push(cand);
        }

        let count = candidates.len() as u64;
        let hot = HotIndex::from_candidates(candidates, count, 64);
        prop_assert!(hot.validate_invariants().is_ok());

        let ctx = SearchContext {
            active_app: Some("Editor"),
            now_ms: 100_000,
        };
        let spec = HotQuerySpec {
            tab: FilterTab::All,
            group_id: None,
            query: &query,
            hide_favorites_in_all: false,
            ctx,
            limit,
        };
        let with_mask = hot.query_internal(spec, true);
        let brute_force = hot.query_internal(spec, false);
        prop_assert_eq!(with_mask, brute_force);
    }
}

#[test]
fn counterexample_clear_unpinned_resets_stale_max_cold_ceiling() {
    // When `from_prefix` receives a prefix composed entirely of top-pinned rows, it conservatively
    // sets `cold_ceiling = (i64::MAX, i64::MAX)`. After `clear_unpinned()`, that stale ceiling
    // must be cleared so subsequent ordinary evictions re-establish a tight ceiling and allow
    // hot-page coverage to work again.
    let mut pinned_prefix = Vec::new();
    for id in 1..=3 {
        let mut cand = make_candidate(id, &format!("pin-{id}"), id * 10);
        cand.summary.pin_order = Some(id);
        pinned_prefix.push(cand);
    }
    let mut hot = HotIndex::from_prefix(pinned_prefix, Vec::new(), 10, 3);
    assert_eq!(hot.cold_ceiling, Some((i64::MAX, i64::MAX)));

    hot.clear_unprotected();
    assert_eq!(hot.cold_ceiling, None);

    // Unpin items so ordinary rows can evict cleanly under soft_cap = 3.
    hot.sync_pin_orders(&[]);
    hot.clear_unprotected();
    hot.set_total_db_count(0);

    for id in 10..=15 {
        hot.upsert(make_candidate(id, &format!("row-{id}"), id * 100));
        hot.set_total_db_count((id - 9) as u64);
    }
    assert!(hot.validate_invariants().is_ok());
    let page = hot.query(FilterTab::All, None, "", false, SearchContext::default(), 2);
    assert_eq!(page.len(), 2);
    assert!(
        hot.covers_page_end(&page[1]),
        "stale MAX cold_ceiling must not permanently disable hot page coverage"
    );
}

#[test]
fn property_clear_unpinned_never_retains_stale_cold_ceiling() {
    for soft_cap in [1usize, 2, 4, 8] {
        for total in (soft_cap + 1)..=(soft_cap + 6) {
            let mut rows = Vec::new();
            for i in 1..=total {
                let mut cand = make_candidate(i as i64, &format!("item-{i}"), (i as i64) * 50);
                if i == 1 {
                    cand.summary.is_favorite = true;
                }
                rows.push(cand);
            }
            let mut hot = HotIndex::from_candidates(rows, total as u64, soft_cap);
            assert!(hot.cold_ceiling.is_some());
            hot.clear_unprotected();
            assert_eq!(hot.cold_ceiling, None);
            assert!(hot.validate_invariants().is_ok());
        }
    }
}

#[test]
fn counterexample_hot_index_byte_budget_bounds_huge_text_history_and_protects_pinned() {
    let mut rows = Vec::new();
    let big_chunk = "B".repeat(32 * 1024);
    for id in 1..=20_i64 {
        let mut cand = make_candidate(id, &format!("{id:03}-{big_chunk}"), id * 100);
        if id == 1 {
            cand.summary.is_favorite = true;
        }
        if id == 2 {
            cand.summary.pin_order = Some(1);
        }
        rows.push(cand);
    }

    let hot = HotIndex::from_candidates_with_byte_budget(rows, 20, 5_000, 200 * 1024);
    assert!(hot.validate_invariants().is_ok());
    assert!(
        hot.contains(ClipItemId(1)) && hot.contains(ClipItemId(2)),
        "protected favorite and top-pinned rows must never be evicted by byte budget"
    );
    assert!(
        hot.len() < 20,
        "byte budget must evict oldest unprotected huge-text rows before hitting count cap"
    );
    assert!(hot.resident_bytes() <= 200 * 1024);
    assert!(hot.cold_ceiling.is_some());
}

proptest! {
    #[test]
    fn property_hot_index_byte_budget_maintains_resident_bytes_and_invariants(
        ops in prop::collection::vec((0u8..4u8, 1i64..24i64, 0usize..4096usize, any::<bool>()), 1..64)
    ) {
        let mut hot = HotIndex::with_byte_budget(12, 12 * 1024);
        for (step, (op, id, payload_len, pinned)) in ops.into_iter().enumerate() {
            match op {
                0 | 1 => {
                    let mut cand = make_candidate(id, &"z".repeat(payload_len), (step as i64 + 1) * 10);
                    cand.summary.is_favorite = pinned;
                    hot.upsert(cand);
                }
                2 => {
                    let _ = hot.update_alias(ClipItemId(id), &"a".repeat(payload_len / 4));
                }
                _ => {
                    let _ = hot.update_tags(
                        ClipItemId(id),
                        if pinned { vec!["keep".to_owned()] } else { Vec::new() },
                    );
                }
            }
            prop_assert!(hot.validate_invariants().is_ok());
        }
    }
}
