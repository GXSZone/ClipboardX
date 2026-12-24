//! Unit tests for `history_maintenance` transactional updates, pin compaction, and GC index plans.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cbx_domain::{BlobStorePort, ClipKind, SmartSubtype};

use super::*;
use crate::crypto::BlobStore;
use crate::history_repo::NewClipRecord;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Result<Self, std::io::Error> {
        let path = std::env::temp_dir().join(format!(
            "cbx_hist_maint_{label}_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn sample_rec(
    hash: &str,
    text: &str,
    ts: i64,
    blob_ref: Option<String>,
    meta_json: &str,
) -> NewClipRecord {
    let formats = match blob_ref {
        Some(blob_hash) => vec![crate::history_formats::NewFormatRecord::canonical_blob(
            cbx_domain::CANONICAL_MIME_TEXT_PLAIN,
            blob_hash,
            text.len() as u64,
        )],
        None => vec![crate::history_formats::NewFormatRecord::canonical_inline(
            cbx_domain::CANONICAL_MIME_TEXT_PLAIN,
            text.as_bytes().to_vec(),
        )],
    };
    NewClipRecord {
        content_hash: hash.to_owned(),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: text.to_owned(),
        search_text: text.to_owned(),
        pinyin_index: String::new(),
        thumb_ref: None,
        meta_json: meta_json.to_owned(),
        source_app_name: Some("Editor".to_owned()),
        source_app_id: None,
        byte_size: text.len() as u64,
        timestamp_ms: ts,
        formats,
    }
}

#[test]
fn clear_unpinned_update_text_record_and_otp_purge_preserve_protected_items() -> TestResult {
    let dir = TempDirGuard::new("tx_atomicity")?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let store = HistoryStore::open(&dir.path().join("history.db"), blobs)?;

    let b_unpinned = store.blobs().put_bytes(b"unpinned blob payload")?;
    let b_pinned = store.blobs().put_bytes(b"pinned blob payload")?;
    let _unpinned_id = store.clips().upsert_item(&sample_rec(
        "h_unp",
        "unpinned",
        1_000,
        Some(b_unpinned.clone()),
        "{}",
    ))?;
    let pinned_id = store.clips().upsert_item(&sample_rec(
        "h_pin",
        "pinned",
        2_000,
        Some(b_pinned.clone()),
        "{}",
    ))?;
    store.clips().pin_item(pinned_id)?;

    assert_eq!(store.retention().clear_unprotected()?, 1);
    assert!(store.blobs().get_bytes(&b_unpinned).is_err());
    assert_eq!(store.blobs().get_bytes(&b_pinned)?, b"pinned blob payload");

    // update_text_record duplicate merge commits UPDATE + tombstone in a single transaction,
    // compacts remaining pin_order, and GCs the replaced blob.
    let b_merge = store.blobs().put_bytes(b"merge source blob")?;
    let id_target =
        store
            .clips()
            .upsert_item(&sample_rec("h_dup_target", "target", 3_000, None, "{}"))?;
    let id_source = store.clips().upsert_item(&sample_rec(
        "h_dup_src",
        "source",
        4_000,
        Some(b_merge.clone()),
        "{}",
    ))?;
    store.clips().pin_item(id_source)?;
    let id_pin_tail = store
        .clips()
        .upsert_item(&sample_rec("h_tail", "tail", 5_000, None, "{}"))?;
    store.clips().pin_item(id_pin_tail)?;

    let merged_id = store.clips().update_text_record(
        id_source,
        &sample_rec("h_dup_target", "target", 9_000, None, "{}"),
    )?;
    assert_eq!(merged_id, id_target);
    assert!(store.clips().get_item(id_source).is_err());
    assert!(store.blobs().get_bytes(&b_merge).is_err());
    let target_item = store.clips().get_item(id_target)?;
    assert_eq!(target_item.summary.use_count, 2);
    assert_eq!(target_item.summary.updated_at_ms, 9_000);
    assert_eq!(
        store.clips().list_pinned_ids()?,
        vec![pinned_id, id_pin_tail]
    );
    assert_eq!(
        store.clips().get_item(id_pin_tail)?.summary.pin_order,
        Some(2)
    );

    // Grouped OTP item survives purge_expired_otp while ungrouped expired OTP is removed.
    let grp = store.taxonomy().create_group("Ops", 10_000)?;
    let otp_grouped = store.clips().upsert_item(&sample_rec(
        "h_otp_grp",
        "123456",
        1_000,
        None,
        "{\"is_otp\":true}",
    ))?;
    store.taxonomy().assign_group(otp_grouped, Some(grp))?;
    let _otp_ephemeral = store.clips().upsert_item(&sample_rec(
        "h_otp_tmp",
        "654321",
        1_000,
        None,
        "{\"is_otp\":true}",
    ))?;
    assert_eq!(store.retention().purge_expired_otp(2_000)?, 1);
    assert!(store.clips().get_item(otp_grouped).is_ok());

    Ok(())
}

#[test]
fn counterexample_batch_delete_624_images_uses_covering_indexes_without_table_scan() -> TestResult {
    let dir = TempDirGuard::new("batch_624_images")?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let store = HistoryStore::open(&dir.path().join("history.db"), blobs)?;

    // Verify via EXPLAIN QUERY PLAN that blob reference GC hits both covering partial
    // indexes and performs zero full-table SCAN passes over `clip_items` or `item_formats`.
    {
        let conn = store.lock_conn()?;
        let explain_sql = format!("EXPLAIN QUERY PLAN {GC_BLOB_REFERENCED_EXISTS_SQL}");
        let mut stmt = conn.prepare(&explain_sql)?;
        let details: Vec<String> = stmt
            .query_map(params!["deadbeef"], |r| r.get::<_, String>(3))?
            .collect::<Result<Vec<_>, _>>()?;
        let joined = details.join("\n");
        assert!(
            !joined.contains("SCAN clip_items") && !joined.contains("SCAN item_formats"),
            "blob GC query plan must not perform any table SCAN:\n{joined}"
        );
        assert!(joined.contains("idx_items_thumb_ref"), "{joined}");
        assert!(joined.contains("idx_item_formats_blob"), "{joined}");
    }

    let shared_blob = store.blobs().put_bytes(b"shared-protected-png")?;
    let protected_pin_blob = store.blobs().put_bytes(b"pinned-only-png")?;

    let fav_id = store.clips().upsert_item(&NewClipRecord {
        kind: ClipKind::Image,
        thumb_ref: Some(shared_blob.clone()),
        ..sample_rec(
            "img_fav",
            "Screenshot 100x100",
            1_000,
            Some(shared_blob.clone()),
            "{}",
        )
    })?;
    store.clips().toggle_favorite(fav_id)?;

    let top_pin_id = store.clips().upsert_item(&NewClipRecord {
        kind: ClipKind::Image,
        ..sample_rec(
            "img_top_pin",
            "Screenshot 200x200",
            2_000,
            Some(protected_pin_blob.clone()),
            "{}",
        )
    })?;
    store.clips().pin_item(top_pin_id)?;

    let mut target_ids = Vec::with_capacity(624);
    let mut unique_blobs = Vec::with_capacity(624);
    for idx in 0..624usize {
        let b_hash = store
            .blobs()
            .put_bytes(format!("ephemeral-image-payload-{idx}").as_bytes())?;
        let t_hash = if idx == 0 {
            // First deleted image shares `shared_blob` with `fav_id`; GC must retain it.
            shared_blob.clone()
        } else {
            store
                .blobs()
                .put_bytes(format!("ephemeral-thumb-payload-{idx}").as_bytes())?
        };
        let id = store.clips().upsert_item(&NewClipRecord {
            kind: ClipKind::Image,
            thumb_ref: Some(t_hash),
            ..sample_rec(
                &format!("img_unprotected_{idx}"),
                &format!("Screenshot {idx}"),
                3_000 + idx as i64,
                Some(b_hash.clone()),
                "{}",
            )
        })?;
        target_ids.push(id);
        unique_blobs.push(b_hash);
    }

    let deleted = store.clips().delete_items_batch(&target_ids)?;
    assert_eq!(deleted, 624);
    assert_eq!(store.clips().total_count()?, 2);
    assert!(store.clips().get_item(fav_id).is_ok());
    assert!(store.clips().get_item(top_pin_id).is_ok());
    assert!(store.blobs().get_bytes(&shared_blob).is_ok());
    assert!(store.blobs().get_bytes(&protected_pin_blob).is_ok());
    for dead_hash in &unique_blobs {
        assert!(store.blobs().get_bytes(dead_hash).is_err());
    }

    Ok(())
}

#[test]
fn property_batch_delete_and_group_assign_match_sequential_invariants() -> TestResult {
    let dir = TempDirGuard::new("prop_batch_invariants")?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let store = HistoryStore::open(&dir.path().join("history.db"), blobs)?;
    let grp = store.taxonomy().create_group("BatchGroup", 500)?;

    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let blob_pool: Vec<String> = (0..12)
        .map(|i| store.blobs().put_bytes(format!("pool-blob-{i}").as_bytes()))
        .collect::<Result<Vec<_>, _>>()?;

    let mut live_items: Vec<(ClipItemId, usize)> = Vec::new();
    for i in 0..48usize {
        let b_idx = (next_u64() as usize) % blob_pool.len();
        let id = store.clips().upsert_item(&sample_rec(
            &format!("prop_h_{i}"),
            &format!("prop_text_{i}"),
            10_000 + i as i64,
            Some(blob_pool[b_idx].clone()),
            "{}",
        ))?;
        if next_u64() % 3 == 0 {
            store.clips().pin_item(id)?;
        }
        if next_u64() % 4 == 0 {
            store.clips().toggle_favorite(id)?;
        }
        live_items.push((id, b_idx));
    }

    // Batch group assignment with duplicate and non-existent IDs updates only active unique rows.
    let mut assign_batch = vec![live_items[0].0, live_items[0].0, ClipItemId(999_999)];
    for &(id, _) in live_items.iter().step_by(5) {
        assign_batch.push(id);
    }
    let expected_unique_assign: BTreeSet<ClipItemId> = assign_batch
        .iter()
        .copied()
        .filter(|id| live_items.iter().any(|(lid, _)| lid == id))
        .collect();
    assert_eq!(
        store
            .taxonomy()
            .assign_group_batch(&assign_batch, Some(grp))?,
        expected_unique_assign.len()
    );
    for &gid_item in &expected_unique_assign {
        assert_eq!(
            store.clips().get_item(gid_item)?.summary.group_id,
            Some(grp)
        );
    }

    // Random batch deletions maintain contiguous 1..=K `pin_order` and exact blob reference GC.
    for round in 0..4usize {
        let mut to_delete = Vec::new();
        for &(id, _) in &live_items {
            if (next_u64() as usize + round).is_multiple_of(3) {
                to_delete.push(id);
                if next_u64().is_multiple_of(2) {
                    to_delete.push(id);
                }
            }
        }
        to_delete.push(ClipItemId(888_000 + round as i64));

        let del_set: BTreeSet<ClipItemId> = to_delete
            .iter()
            .copied()
            .filter(|id| live_items.iter().any(|(lid, _)| lid == id))
            .collect();
        let deleted = store.clips().delete_items_batch(&to_delete)?;
        assert_eq!(deleted, del_set.len());
        live_items.retain(|(id, _)| !del_set.contains(id));

        // Invariant 1: surviving top-pinned items retain contiguous 1..=K `pin_order`.
        let pinned_ids = store.clips().list_pinned_ids()?;
        for (idx, pid) in pinned_ids.iter().enumerate() {
            assert_eq!(
                store.clips().get_item(*pid)?.summary.pin_order,
                Some((idx + 1) as i64)
            );
        }

        // Invariant 2: blob exists on disk iff at least one surviving live item still references it.
        for (b_idx, hash) in blob_pool.iter().enumerate() {
            let still_used = live_items.iter().any(|(_, used_idx)| *used_idx == b_idx);
            assert_eq!(store.blobs().get_bytes(hash).is_ok(), still_used);
        }
    }

    Ok(())
}

#[test]
fn counterexample_noop_pin_move_writes_zero_sync_oplog_entries() -> TestResult {
    let dir = TempDirGuard::new("noop_pin_move_oplog")?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let store = HistoryStore::open(&dir.path().join("history.db"), blobs)?;

    let id1 = store
        .clips()
        .upsert_item(&sample_rec("noop_h1", "first", 1_000, None, "{}"))?;
    let id2 = store
        .clips()
        .upsert_item(&sample_rec("noop_h2", "second", 2_000, None, "{}"))?;
    assert_eq!(store.clips().pin_item(id1)?, 1);
    assert_eq!(store.clips().pin_item(id2)?, 2);

    let oplog_count = || -> Result<i64, StorageError> {
        let conn = store.lock_conn()?;
        conn.query_row("SELECT COUNT(*) FROM sync_oplog", [], |r| r.get(0))
            .map_err(|err| StorageError::database(err.to_string()))
    };
    let hlc_of = |id: ClipItemId| -> Result<String, StorageError> {
        let conn = store.lock_conn()?;
        conn.query_row(
            "SELECT hlc_clock FROM clip_items WHERE id = ?1",
            params![id.0],
            |r| r.get(0),
        )
        .map_err(|err| StorageError::database(err.to_string()))
    };

    let baseline_ops = oplog_count()?;
    let baseline_hlc_1 = hlc_of(id1)?;
    let baseline_hlc_2 = hlc_of(id2)?;

    assert_eq!(
        store.clips().move_pinned_item(id1, PinMoveDirection::Up)?,
        Some(1)
    );
    assert_eq!(
        store.clips().move_pinned_item(id1, PinMoveDirection::Top)?,
        Some(1)
    );
    assert_eq!(store.clips().move_pinned_to(id1, 0)?, Some(1));
    assert_eq!(
        store
            .clips()
            .move_pinned_item(id2, PinMoveDirection::Down)?,
        Some(2)
    );
    assert_eq!(store.clips().move_pinned_to(id2, 99)?, Some(2));
    assert_eq!(store.clips().pin_item(id1)?, 1);

    assert_eq!(store.clips().list_pinned_ids()?, vec![id1, id2]);
    assert_eq!(oplog_count()?, baseline_ops);
    assert_eq!(hlc_of(id1)?, baseline_hlc_1);
    assert_eq!(hlc_of(id2)?, baseline_hlc_2);

    // An actual slot swap still emits exactly one metadata sync_oplog record.
    assert_eq!(
        store.clips().move_pinned_item(id2, PinMoveDirection::Up)?,
        Some(1)
    );
    assert_eq!(store.clips().list_pinned_ids()?, vec![id2, id1]);
    assert_eq!(oplog_count()?, baseline_ops + 1);

    Ok(())
}

#[test]
fn property_pin_and_paste_promote_queries_use_partial_indexes_without_hard_hint() -> TestResult {
    let dir = TempDirGuard::new("partial_indexes_resilient")?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let store = HistoryStore::open(&dir.path().join("history.db"), blobs)?;

    let mut ids = Vec::new();
    for idx in 0..32usize {
        let id = store.clips().upsert_item(&sample_rec(
            &format!("idx_h_{idx}"),
            &format!("idx_text_{idx}"),
            10_000 + idx as i64,
            None,
            "{}",
        ))?;
        if idx < 4 {
            store.clips().pin_item(id)?;
        }
        ids.push(id);
    }

    {
        let conn = store.lock_conn()?;
        let explain = |sql: &str| -> Result<String, Box<dyn std::error::Error>> {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
            let rows: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(3))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows.join("\n"))
        };

        let list_plan = explain(
            "SELECT id FROM clip_items
             WHERE lifecycle_state = 'active' AND pin_order IS NOT NULL
             ORDER BY pin_order, id",
        )?;
        assert!(
            list_plan.contains("COVERING INDEX idx_items_pin_order")
                && !list_plan.contains("SCAN clip_items")
                && !list_plan.contains("TEMP B-TREE"),
            "list_pinned_ids plan should use covering idx_items_pin_order without temp sort:\n{list_plan}"
        );

        let max_plan = explain(
            "SELECT COALESCE(MAX(pin_order), 0) FROM clip_items
             WHERE lifecycle_state = 'active' AND pin_order IS NOT NULL",
        )?;
        assert!(
            max_plan.contains("COVERING INDEX idx_items_pin_order")
                && !max_plan.contains("SCAN clip_items"),
            "MAX(pin_order) plan should use covering idx_items_pin_order:\n{max_plan}"
        );

        let shift_plan = explain(
            "UPDATE clip_items SET pin_order = pin_order + 1
             WHERE lifecycle_state = 'active' AND pin_order BETWEEN 1 AND 3",
        )?;
        assert!(
            shift_plan.contains("idx_items_pin_order") && !shift_plan.contains("SCAN clip_items"),
            "shift_pin_neighbors plan should use idx_items_pin_order:\n{shift_plan}"
        );

        let promote_plan = explain(&format!(
            "SELECT updated_at FROM clip_items
             WHERE lifecycle_state = 'active' AND pin_order IS NULL AND id != {}
             ORDER BY updated_at DESC LIMIT 1",
            ids[4].0
        ))?;
        assert!(
            promote_plan.contains("idx_items_unpinned_updated")
                && !promote_plan.contains("SCAN clip_items")
                && !promote_plan.contains("TEMP B-TREE"),
            "record_paste_usage promote plan should use idx_items_unpinned_updated without temp sort:\n{promote_plan}"
        );

        // Dropping the partial indexes must degrade gracefully instead of failing with
        // SQLite's "no such index" error from hard INDEXED BY hints.
        conn.execute_batch(
            "DROP INDEX idx_items_pin_order; DROP INDEX idx_items_unpinned_updated;",
        )?;
    }

    assert_eq!(
        store
            .clips()
            .move_pinned_item(ids[2], PinMoveDirection::Top)?,
        Some(1)
    );
    assert_eq!(
        store.clips().list_pinned_ids()?,
        vec![ids[2], ids[0], ids[1], ids[3]]
    );
    assert!(store.clips().unpin_item(ids[0])?);
    assert_eq!(
        store.clips().list_pinned_ids()?,
        vec![ids[2], ids[1], ids[3]]
    );

    let oldest_unpinned = ids[4];
    let promoted =
        store
            .clips()
            .record_paste_usage(oldest_unpinned, Some("Editor"), 50_000, true)?;
    assert!(promoted);
    let item = store.clips().get_item(oldest_unpinned)?;
    assert_eq!(item.summary.updated_at_ms, 50_000);

    // Simulate a legacy database carrying old partial index definitions without leading
    // `lifecycle_state`; reopening HistoryStore must upgrade both indexes idempotently.
    {
        let conn = store.lock_conn()?;
        conn.execute_batch(
            "CREATE INDEX idx_items_pin_order ON clip_items(pin_order ASC) WHERE pin_order IS NOT NULL;
             CREATE INDEX idx_items_unpinned_updated ON clip_items(updated_at DESC) WHERE lifecycle_state = 'active' AND pin_order IS NULL;",
        )?;
    }
    drop(store);

    let reopened_blobs: Arc<dyn BlobStorePort> =
        Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let reopened = HistoryStore::open(&dir.path().join("history.db"), reopened_blobs)?;
    let conn = reopened.lock_conn()?;
    let mut stmt = conn.prepare(
        "EXPLAIN QUERY PLAN
         SELECT id FROM clip_items
         WHERE lifecycle_state = 'active' AND pin_order IS NOT NULL
         ORDER BY pin_order, id",
    )?;
    let upgraded_plan: String = stmt
        .query_map([], |r| r.get::<_, String>(3))?
        .collect::<Result<Vec<_>, _>>()?
        .join("\n");
    assert!(
        upgraded_plan.contains("COVERING INDEX idx_items_pin_order")
            && !upgraded_plan.contains("TEMP B-TREE"),
        "reopening legacy DB must upgrade idx_items_pin_order:\n{upgraded_plan}"
    );

    Ok(())
}

#[test]
fn counterexample_gc_skips_staged_blob_until_reference_is_committed() -> TestResult {
    let dir = TempDirGuard::new("gc_pending_marker")?;
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    let store = HistoryStore::open(&dir.path().join("history.db"), blobs)?;

    // Process A stages a blob (as clip_ops does before ingest_record) and has not committed yet.
    let staged = store.blobs().put_bytes(b"concurrently staged payload")?;
    assert!(
        store.blobs().is_blob_pending(&staged),
        "staging must publish a pending-commit marker"
    );

    // Process B's GC sees the blob unreferenced in SQLite but must not unlink it while pending.
    store.gc_blob_if_unreferenced(&staged)?;
    assert_eq!(
        store.blobs().get_bytes(&staged)?,
        b"concurrently staged payload",
        "pending staged blob must survive concurrent GC"
    );

    // Process A commits the row referencing the staged blob; the marker is cleared.
    store.clips().upsert_item(&sample_rec(
        "h_staged",
        "staged",
        1_000,
        Some(staged.clone()),
        "{}",
    ))?;
    assert!(
        !store.blobs().is_blob_pending(&staged),
        "committing the referencing row must clear the pending marker"
    );

    // Once the row is deleted and no longer referenced, GC reclaims the blob normally.
    store.retention().clear_unprotected()?;
    assert!(
        store.blobs().get_bytes(&staged).is_err(),
        "unreferenced committed blob must be reclaimed"
    );
    Ok(())
}
