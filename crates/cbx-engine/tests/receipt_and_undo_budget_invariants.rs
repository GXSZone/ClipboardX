//! Invariants proving strict separation between bounded in-process command deduplication
//! receipts and short-lived undo payload budgets across large text/image/thumbnail deletions,
//! receipt eviction beyond 1024 entries, expiry/revocation clearing, and restart boundaries.

mod common;
#[path = "common/services.rs"]
mod services;

use cbx_domain::{
    AppConfig, BatchDeleteCommand, CapturedClipboardEvent, ClipboardPayload, CommandId,
    UndoCaptureBudget, WriteOutcome, WriteRejectReason,
};
use cbx_engine::{CoreEngine, MAX_COMMAND_RECEIPTS, MAX_COMMAND_RECEIPTS_BYTES};
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_text_event(text: &str, ts_ms: i64) -> CapturedClipboardEvent {
    CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: text.to_owned(),
        },
        native_formats: Vec::new(),
        source_app_name: Some("Editor".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: ts_ms,
    }
}

fn make_synthetic_png(width: u32, height: u32, seed: u8) -> Result<Vec<u8>, String> {
    let mut img = image::RgbaImage::new(width, height);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let r = ((x.wrapping_mul(17) ^ y.wrapping_mul(31)) as u8).wrapping_add(seed);
        let g = ((x.wrapping_mul(7).wrapping_add(y.wrapping_mul(13))) as u8).wrapping_add(seed);
        let b = ((x ^ y) as u8).wrapping_add(seed);
        *px = image::Rgba([r, g, b, 255]);
    }
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    img.write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|err| format!("encode synthetic png failed: {err}"))?;
    Ok(out)
}

fn make_image_event(
    png_bytes: Vec<u8>,
    width: u32,
    height: u32,
    ts_ms: i64,
) -> CapturedClipboardEvent {
    CapturedClipboardEvent {
        payload: ClipboardPayload::Image {
            png_bytes,
            width,
            height,
        },
        native_formats: Vec::new(),
        source_app_name: Some("Viewer".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: ts_ms,
    }
}

/// Repeatedly batch-deletes large images (with thumbnails) and large text markers, crossing
/// single-batch byte cap, aggregate receipt byte cap, and the 1025th receipt boundary.
#[test]
fn rev14_a_batch_delete_receipts_never_hold_undo_payloads_and_stay_bounded_past_1025() -> TestResult
{
    let dir = TempDirGuard::new("rev14_a_receipt_and_undo_bounds")?;
    let (store, vault) = open_services(dir.path())?;
    let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let _ = engine.set_ui_visible(true);
    let ds = engine.snapshot_handle().load_full().dataset_epoch;

    // 1. Delete a batch containing a large synthetic PNG (plus thumbnail) and large marked text.
    let big_png = make_synthetic_png(384, 384, 11)?;
    let img_id = engine
        .ingest_event(make_image_event(
            big_png.clone(),
            384,
            384,
            1_700_000_001_000,
        ))?
        .ok_or("expected image clip id")?;
    let big_text = format!("REV14-MARKER-TEXT-{}", "A".repeat(120 * 1024));
    let text_id = engine
        .ingest_event(make_text_event(&big_text, 1_700_000_002_000))?
        .ok_or("expected text clip id")?;

    let generous_budget = UndoCaptureBudget {
        max_items: 16,
        max_single_blob_bytes: 2 * 1024 * 1024,
        max_total_blob_bytes: 4 * 1024 * 1024,
    };
    let cid_big = CommandId::next();
    let mut cmd = BatchDeleteCommand::new(vec![img_id, text_id], Some(generous_budget))
        .with_dataset_epoch(ds);
    cmd.command_id = cid_big;
    let first_out = engine.execute_delete_items_batch(cmd.clone());
    let (deleted_count, first_snaps) = first_out
        .into_value()
        .ok_or("expected first batch delete to commit")?;
    assert_eq!(deleted_count, 2);
    assert_eq!(first_snaps.len(), 2);
    let captured_bytes: usize = first_snaps
        .iter()
        .fold(0usize, |acc, s| acc.saturating_add(s.estimated_bytes()));
    assert!(
        captured_bytes > 120 * 1024,
        "captured undo snapshots must include real text + image + thumb payload bytes ({captured_bytes})"
    );

    // Receipt cache must stay tiny (scalar summary only) even immediately after deleting >120 KiB.
    let (entries_after_big, bytes_after_big, peak_after_big) = engine.command_receipt_stats();
    assert_eq!(entries_after_big, 1);
    assert!(
        bytes_after_big < 2048,
        "receipt cache retained {bytes_after_big} bytes instead of compact summary"
    );

    // 2. Tight single-batch byte cap omits oversized items instead of overflowing undo capture.
    let huge_text = format!("REV14-HUGE-{}", "B".repeat(96 * 1024));
    let huge_id = engine
        .ingest_event(make_text_event(&huge_text, 1_700_000_003_000))?
        .ok_or("expected huge text id")?;
    let tight_budget = UndoCaptureBudget {
        max_items: 8,
        max_single_blob_bytes: 32 * 1024,
        max_total_blob_bytes: 32 * 1024,
    };
    let tight_out = engine.execute_delete_items_batch(
        BatchDeleteCommand::new(vec![huge_id], Some(tight_budget)).with_dataset_epoch(ds),
    );
    let (tight_deleted, tight_snaps) = tight_out
        .into_value()
        .ok_or("expected tight-budget delete to commit")?;
    assert_eq!(tight_deleted, 1);
    assert!(
        tight_snaps.is_empty(),
        "item exceeding UndoCaptureBudget total byte cap must not produce an oversized snapshot"
    );

    // 3. Cross the 1025th command receipt boundary and confirm entry + byte ceilings hold strictly.
    let mut all_ids = Vec::with_capacity(MAX_COMMAND_RECEIPTS + 5);
    for i in 0..(MAX_COMMAND_RECEIPTS + 5) {
        let id = engine
            .ingest_event(make_text_event(
                &format!("rev14-stream-item-{i}"),
                1_700_000_100_000 + i as i64,
            ))?
            .ok_or("expected stream item id")?;
        all_ids.push(id);
    }
    for id in all_ids {
        let out = engine.execute_delete_items_batch(
            BatchDeleteCommand::new(vec![id], Some(generous_budget)).with_dataset_epoch(ds),
        );
        assert!(out.is_committed());
        let (count, resident, peak) = engine.command_receipt_stats();
        assert!(count <= MAX_COMMAND_RECEIPTS);
        assert!(resident <= MAX_COMMAND_RECEIPTS_BYTES);
        assert!(peak <= MAX_COMMAND_RECEIPTS_BYTES);
    }
    let (final_count, final_resident, final_peak) = engine.command_receipt_stats();
    assert_eq!(final_count, MAX_COMMAND_RECEIPTS);
    assert!(final_resident <= MAX_COMMAND_RECEIPTS_BYTES);
    assert!(final_peak <= MAX_COMMAND_RECEIPTS_BYTES);
    eprintln!(
        "REV14_A_CURVE: big_undo_bytes={captured_bytes} receipt_after_big={bytes_after_big} peak_after_big={peak_after_big} final_receipts={final_count} final_resident={final_resident} final_peak={final_peak}"
    );
    Ok(())
}

/// Re-reading a cached batch-delete receipt after undo expiry/drop, receipt eviction, or restart
/// never resurrects original deleted payloads and obeys exact deduplication scope boundaries.
#[test]
fn rev14_b_and_c_duplicate_command_across_valid_expired_evicted_and_restart_boundaries()
-> TestResult {
    let dir = TempDirGuard::new("rev14_bc_receipt_lifecycle")?;
    let (store, vault) = open_services(dir.path())?;
    let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let _ = engine.set_ui_visible(true);
    let ds = engine.snapshot_handle().load_full().dataset_epoch;

    let marker = "REV14-SECRET-UNDO-PAYLOAD-MARKER";
    let target_id = engine
        .ingest_event(make_text_event(marker, 1_700_000_500_000))?
        .ok_or("expected target clip id")?;

    let budget = UndoCaptureBudget {
        max_items: 8,
        max_single_blob_bytes: 1024 * 1024,
        max_total_blob_bytes: 2 * 1024 * 1024,
    };
    let cid_target = CommandId::next();
    let mut cmd = BatchDeleteCommand::new(vec![target_id], Some(budget)).with_dataset_epoch(ds);
    cmd.command_id = cid_target;

    // 1. Initial commit delivers the undo snapshot once to the caller.
    let first = engine.execute_delete_items_batch(cmd.clone());
    assert!(first.is_committed());
    let (del1, snaps1) = first.into_value().ok_or("missing first delete value")?;
    assert_eq!(del1, 1);
    assert_eq!(snaps1.len(), 1);
    assert_eq!(snaps1[0].item.full_text, marker);
    let oplog_after_first = store.sync_oplog().list_sync_oplog_since(0, 100)?.len();

    // Caller drops/expires the undo payload independently.
    drop(snaps1);

    // 2. Case A (within receipt window, after undo payload dropped/expired): duplicate CommandId
    //    must NOT re-execute SQLite/oplog deletion and MUST NOT resurrect undo payload snapshots.
    let dup_in_window = engine.execute_delete_items_batch(cmd.clone());
    assert!(dup_in_window.is_committed());
    let (del_dup, snaps_dup) = dup_in_window
        .into_value()
        .ok_or("missing cached receipt value")?;
    assert_eq!(del_dup, 1);
    assert!(
        snaps_dup.is_empty(),
        "cached receipt must never resurrect expired or dropped undo payloads"
    );
    assert_eq!(
        store.sync_oplog().list_sync_oplog_since(0, 100)?.len(),
        oplog_after_first,
        "in-window duplicate must not emit duplicate tombstone/oplog writes"
    );

    // 3. Case B (after receipt eviction beyond 1024 entries): resubmitting the old CommandId
    //    reconciles against authoritative SQLite state (target already deleted -> Rejected::NotFound)
    //    rather than blindly replaying or fabricating an undo payload.
    for i in 0..(MAX_COMMAND_RECEIPTS + 2) {
        let id = engine
            .ingest_event(make_text_event(
                &format!("evict-receipt-{i}"),
                1_700_000_600_000 + i as i64,
            ))?
            .ok_or("expected evict item id")?;
        let out = engine.execute_delete_items_batch(
            BatchDeleteCommand::new(vec![id], None).with_dataset_epoch(ds),
        );
        assert!(out.is_committed());
    }
    let oplog_before_evicted_dup = store.sync_oplog().list_sync_oplog_since(0, 10_000)?.len();
    let after_eviction = engine.execute_delete_items_batch(cmd.clone());
    assert!(
        matches!(
            after_eviction,
            WriteOutcome::Rejected {
                reason: WriteRejectReason::NotFound,
                ..
            }
        ),
        "evicted CommandId must reconcile against live storage (NotFound), got {after_eviction:?}"
    );
    assert_eq!(
        store.sync_oplog().list_sync_oplog_since(0, 10_000)?.len(),
        oplog_before_evicted_dup
    );

    // 4. Case C (after full engine restart): in-process receipt cache starts empty; resubmitting
    //    the old CommandId reconciles cleanly against SQLite (NotFound), never re-deletes or
    //    fabricates undoable payloads.
    drop(engine);
    drop(store);
    let (store2, vault2) = open_services(dir.path())?;
    let mut restarted = CoreEngine::new(store2.clone(), vault2, AppConfig::default())?;
    assert_eq!(restarted.command_receipt_stats().0, 0);
    let ds2 = restarted.snapshot_handle().load_full().dataset_epoch;
    let mut cmd_after_restart =
        BatchDeleteCommand::new(vec![target_id], Some(budget)).with_dataset_epoch(ds2);
    cmd_after_restart.command_id = cid_target;
    let after_restart = restarted.execute_delete_items_batch(cmd_after_restart);
    assert!(
        matches!(
            after_restart,
            WriteOutcome::Rejected {
                reason: WriteRejectReason::NotFound,
                ..
            }
        ),
        "post-restart duplicate must reconcile against SQLite instead of claiming cross-restart dedup"
    );
    Ok(())
}
