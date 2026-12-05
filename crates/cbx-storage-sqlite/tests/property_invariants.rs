use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use cbx_model::{ClipItemId, ClipKind, SmartSubtype};
use cbx_storage_sqlite::{HistoryRepository, NewClipInput, VaultRepository};
use proptest::prelude::*;

static DB_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_db_path(tag: &str) -> std::path::PathBuf {
    let seq = DB_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("cbx-prop-db-{tag}-{}-{seq}.db", std::process::id()))
}

#[derive(Debug, Clone)]
enum DbOp {
    Insert {
        key: u8,
        fav: bool,
        sens: bool,
        has_blob: bool,
    },
    Delete(u8),
    QuickClear,
}

fn arb_db_op() -> impl Strategy<Value = DbOp> {
    prop_oneof![
        (1u8..=16, any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(key, fav, sens, has_blob)| DbOp::Insert {
                key,
                fav,
                sens,
                has_blob,
            }
        ),
        (1u8..=16).prop_map(DbOp::Delete),
        Just(DbOp::QuickClear),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// INV-06C: SQLCipher `open` strictly rejects any non-64-hex / SQL-injection key string.
    #[test]
    fn sqlite_repositories_reject_malformed_or_injection_hex_keys(
        bad_key in prop_oneof![
            "[a-f0-9]{0,63}",
            "[a-f0-9]{65,80}",
            "'.*PRAGMA.*",
            "\" OR 1=1;--",
        ]
    ) {
        let p = temp_db_path("badkey");
        prop_assert!(HistoryRepository::open(&p, &bad_key).is_err());
        prop_assert!(VaultRepository::open(&p, &bad_key).is_err());
        let _ = fs::remove_file(&p);
    }

    /// INV-04 + INV-05: Random sequence of inserts, favorites, blob refs, deletes, and quick-clear
    /// preserves exact surviving set, blob reference integrity, and QuickClearReport accuracy.
    #[test]
    fn history_repository_matches_oracle_across_random_mutations(
        ops in prop::collection::vec(arb_db_op(), 1..40),
    ) {
        let db_path = temp_db_path("oracle");
        let key = "11".repeat(32);
        let mut repo = HistoryRepository::open(&db_path, &key)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;

        // key -> (ClipItemId, is_fav, is_sens, Option<blob_hash>)
        let mut oracle: BTreeMap<u8, (ClipItemId, bool, bool, Option<String>)> = BTreeMap::new();
        let mut ts = 1000i64;

        for op in ops {
            ts += 10;
            match op {
                DbOp::Insert { key: k, fav, sens, has_blob } => {
                    let hash = format!("{k:064x}");
                    let blob = has_blob.then(|| format!("{:064x}", u16::from(k) + 100));
                    let id = repo
                        .upsert_clip(&NewClipInput {
                            content_hash: hash,
                            kind: ClipKind::Text,
                            subtype: SmartSubtype::Plain,
                            detected_lang: None,
                            preview_text: format!("clip-{k}"),
                            search_text: format!("clip-{k}"),
                            pinyin_index: String::new(),
                            payload_inline: Some(format!("clip-{k}")),
                            blob_ref: blob.clone(),
                            thumb_ref: blob.clone(),
                            meta_json: "{}".to_owned(),
                            source_app_name: None,
                            source_app_id: None,
                            byte_size: 8,
                            is_sensitive: sens,
                            timestamp_ms: ts,
                        })
                        .map_err(|e| TestCaseError::fail(e.to_string()))?;
                    if fav {
                        repo.set_favorite(id, true)
                            .map_err(|e| TestCaseError::fail(e.to_string()))?;
                    }
                    oracle
                        .entry(k)
                        .and_modify(|e| {
                            e.0 = id;
                            if fav {
                                e.1 = true;
                            }
                        })
                        .or_insert((id, fav, sens, blob));
                }
                DbOp::Delete(k) => {
                    if let Some((id, _, _, _)) = oracle.remove(&k) {
                        let (deleted, _) = repo
                            .delete_clip_returning_blobs(id)
                            .map_err(|e| TestCaseError::fail(e.to_string()))?;
                        prop_assert!(deleted);
                    }
                }
                DbOp::QuickClear => {
                    let report = repo
                        .clear_history_keep_favorites_and_accounts()
                        .map_err(|e| TestCaseError::fail(e.to_string()))?;
                    let before = oracle.len();
                    oracle.retain(|_, (_, fav, sens, _)| *fav || *sens);
                    let expected_deleted = before - oracle.len();
                    let expected_favs = oracle.values().filter(|(_, fav, _, _)| *fav).count();
                    let expected_acct = oracle
                        .values()
                        .filter(|(_, fav, sens, _)| !*fav && *sens)
                        .count();
                    prop_assert_eq!(report.deleted_items, expected_deleted);
                    prop_assert_eq!(report.preserved_favorites, expected_favs);
                    prop_assert_eq!(report.preserved_account_clips, expected_acct);
                }
            }

            let refs = repo
                .referenced_blob_hashes()
                .map_err(|e| TestCaseError::fail(e.to_string()))?;
            let expected_refs: HashSet<String> = oracle
                .values()
                .filter_map(|(_, _, _, b)| b.clone())
                .collect();
            prop_assert_eq!(refs, expected_refs);
        }

        drop(repo);
        let _ = fs::remove_file(&db_path);
        let _ = fs::remove_file(db_path.with_extension("db-wal"));
        let _ = fs::remove_file(db_path.with_extension("db-shm"));
    }
}

/// Empirical performance proof for Hotspot #1: O(1) single-row `load_hot_row(id)` incremental
/// sync vs full `hydrate_hot_rows(5000)` on a 1,500-row encrypted SQLCipher database.
#[test]
fn hot_path_incremental_load_hot_row_dramatically_beats_full_rehydrate() {
    let db_path = temp_db_path("perf");
    let key = "22".repeat(32);
    let repo = HistoryRepository::open(&db_path, &key).ok();
    assert!(repo.is_some());
    if let Some(mut repo) = repo {
        let mut last_id = ClipItemId(1);
        for i in 1..=1_500i64 {
            let res = repo.upsert_clip(&NewClipInput {
                content_hash: format!("{i:064x}"),
                kind: ClipKind::Text,
                subtype: SmartSubtype::Plain,
                detected_lang: None,
                preview_text: format!("clipboard entry {i}"),
                search_text: format!("clipboard entry {i}"),
                pinyin_index: String::new(),
                payload_inline: Some(format!("clipboard entry {i}")),
                blob_ref: None,
                thumb_ref: None,
                meta_json: "{}".to_owned(),
                source_app_name: Some("Editor".to_owned()),
                source_app_id: None,
                byte_size: 24,
                is_sensitive: false,
                timestamp_ms: 1_700_000_000_000 + i,
            });
            assert!(res.is_ok());
            if let Ok(id) = res {
                last_id = id;
            }
        }

        let t_full = Instant::now();
        let full = repo.hydrate_hot_rows(5_000);
        let full_us = t_full.elapsed().as_micros();
        assert!(full.is_ok());
        if let Ok(rows) = full {
            assert_eq!(rows.len(), 1_500);
        }

        let t_inc = Instant::now();
        let single = repo.load_hot_row(last_id);
        let inc_us = t_inc.elapsed().as_micros();
        assert!(single.is_ok());
        if let Ok(row) = single {
            assert!(row.is_some());
        }

        // Incremental PK lookup must be strictly faster than full 1,500-row rehydrate.
        assert!(
            inc_us * 10 <= full_us.max(100),
            "expected >=10x speedup on 1,500 rows (inc={inc_us}us, full={full_us}us)"
        );
    }
    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(db_path.with_extension("db-wal"));
    let _ = fs::remove_file(db_path.with_extension("db-shm"));
}
