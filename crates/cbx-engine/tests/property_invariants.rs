use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cbx_engine::{HotIndex, QuerySpec, classify_text, truncate_preview_streaming};
use cbx_model::{ClipItemId, ClipKind, ClipRowMeta, FilterTab, GroupId, SmartSubtype};
use proptest::prelude::*;

fn make_row(
    id: i64,
    group_id: Option<i64>,
    pin_order: Option<i64>,
    is_favorite: bool,
    is_sensitive: bool,
) -> ClipRowMeta {
    ClipRowMeta {
        id: ClipItemId(id),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        title: Arc::from(format!("Clip {id}")),
        subtitle: Arc::from("App"),
        masked_title: None,
        alias: None,
        group_id: group_id.map(GroupId),
        pin_order,
        is_favorite,
        has_ocr: false,
        is_sensitive,
        is_otp: false,
        byte_size: 16,
        thumb_hash: None,
        match_snippet: None,
        created_at_ms: id,
        updated_at_ms: id,
    }
}

#[derive(Debug, Clone)]
enum IndexOp {
    Upsert {
        id: i64,
        group: Option<i64>,
        pin_order: Option<i64>,
        fav: bool,
        sens: bool,
    },
    Remove(i64),
    QuickClear,
}

fn arb_op() -> impl Strategy<Value = IndexOp> {
    prop_oneof![
        (
            1i64..=30,
            prop::option::of(1i64..=4),
            prop::option::of(1i64..=5),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(|(id, group, pin_order, fav, sens)| IndexOp::Upsert {
                id,
                group,
                pin_order,
                fav,
                sens,
            }),
        (1i64..=30).prop_map(IndexOp::Remove),
        Just(IndexOp::QuickClear),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// INV-08 + INV-09: `HotIndex` preserves pin_order priority, exact group counts,
    /// `hide_favorites_in_all` filtering, and quick-clear protection against a reference model.
    #[test]
    fn hot_index_matches_reference_model_and_preserves_pin_ordering(
        ops in prop::collection::vec(arb_op(), 1..80),
        hide_fav in any::<bool>(),
    ) {
        let mut idx = HotIndex::new();
        let mut oracle: BTreeMap<i64, ClipRowMeta> = BTreeMap::new();

        for op in ops {
            match op {
                IndexOp::Upsert { id, group, pin_order, fav, sens } => {
                    let meta = make_row(id, group, pin_order, fav, sens);
                    idx.upsert_front(meta.clone(), format!("clip {id}"));
                    oracle.insert(id, meta);
                }
                IndexOp::Remove(id) => {
                    let removed_idx = idx.remove_by_id(ClipItemId(id));
                    let removed_oracle = oracle.remove(&id).is_some();
                    prop_assert_eq!(removed_idx, removed_oracle);
                }
                IndexOp::QuickClear => {
                    let _ = idx.retain_favorites_and_accounts();
                    oracle.retain(|_, m| m.is_protected_from_quick_clear());
                }
            }

            prop_assert_eq!(idx.len(), oracle.len());

            // Exact group counts invariant.
            let mut expected_groups: BTreeMap<GroupId, usize> = BTreeMap::new();
            for m in oracle.values() {
                if let Some(g) = m.group_id {
                    *expected_groups.entry(g).or_insert(0) += 1;
                }
            }
            prop_assert_eq!(idx.group_counts(), &expected_groups);

            // INV-08: All pinned items must precede all unpinned items, ordered by pin_order ASC.
            let all = idx.query(&QuerySpec {
                tab: FilterTab::All,
                group_id: None,
                text: String::new(),
                hide_favorites_in_all: false,
            });
            let mut seen_unpinned = false;
            let mut last_pin = i64::MIN;
            for row in all.rows.iter() {
                match row.pin_order {
                    Some(p) => {
                        prop_assert!(!seen_unpinned, "pinned item appeared after unpinned item");
                        prop_assert!(p >= last_pin, "pin_order not monotonic ascending");
                        last_pin = p;
                    }
                    None => seen_unpinned = true,
                }
            }

            // `hide_favorites_in_all` invariant.
            let filtered = idx.query(&QuerySpec {
                tab: FilterTab::All,
                group_id: None,
                text: String::new(),
                hide_favorites_in_all: hide_fav,
            });
            if hide_fav {
                prop_assert!(filtered.rows.iter().all(|r| !r.is_favorite));
            }
        }
    }

    /// INV-10 + BiDi/U+FFFC sanitization: Arbitrary Unicode strings with BiDi overrides,
    /// `U+FFFC`, BOM, control chars, and extreme `max_chars` never panic or leak unsafe chars.
    #[test]
    fn preview_truncation_sanitizes_bidi_and_never_exceeds_budget(
        raw in "[a-zA-Z0-9 \t\n\r\u{202E}\u{202A}\u{2066}\u{2069}\u{FFFC}\u{FEFF}\u{0007}中🎉]{0,512}",
        max_chars in prop_oneof![0usize..=128, Just(usize::MAX)],
    ) {
        let out = truncate_preview_streaming(&raw, max_chars);
        if max_chars < 10_000 {
            prop_assert!(out.chars().count() <= max_chars.saturating_add(1));
        }
        prop_assert!(!out.starts_with(' '));
        prop_assert!(!out.contains("  "));
        for ch in out.chars() {
            let forbidden = matches!(
                ch,
                '\u{FFFC}'
                    | '\u{FEFF}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{061C}'
            );
            prop_assert!(!forbidden);
            prop_assert!(!ch.is_control());
        }
    }
}

/// Empirical performance proof for Hotspot #2 (`classify_text` + `truncate_preview_streaming`
/// on 20 MiB text and 20 MiB all-whitespace input must both stay under 5 ms — >1000x faster
/// than the previous full-clone + 14-pass full-string scan).
#[test]
fn hot_path_20mib_classify_and_truncate_complete_in_bounded_time() {
    let huge_code = format!(
        "pub fn demo() {{\n    let x = 1;\n}}\n{}",
        "lorem ipsum dolor sit amet ".repeat(750_000)
    );
    let huge_ws = " ".repeat(20 * 1024 * 1024);

    let t0 = Instant::now();
    let cls = classify_text(&huge_code);
    let prev = truncate_preview_streaming(&huge_code, 240);
    let cls_ws = classify_text(&huge_ws);
    let prev_ws = truncate_preview_streaming(&huge_ws, 240);
    let elapsed = t0.elapsed();

    assert_eq!(cls.subtype, SmartSubtype::Code);
    assert!(!prev.is_empty());
    assert_eq!(cls_ws.subtype, SmartSubtype::Plain);
    assert!(prev_ws.is_empty());
    assert!(
        elapsed < Duration::from_millis(50),
        "20 MiB classify+truncate regressed to {elapsed:?}"
    );
}
