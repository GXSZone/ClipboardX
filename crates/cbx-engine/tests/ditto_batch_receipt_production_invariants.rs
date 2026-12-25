//! Production-path Ditto incremental batch-receipt invariants covering multi-batch failure and
//! rollback, processed-vs-committed progress accounting, post-commit projection rebuild separation,
//! mid-import cancellation, cold restart idempotent continuation, empty/corrupt/duplicate/partial
//! tail inputs, and immediate source SQLite handle release on termination.

mod common;
#[path = "common/services.rs"]
mod services;

use std::path::Path;

use cbx_domain::{AppConfig, DittoImportRun, DittoImportStep, WriteOutcome};
use cbx_engine::{CoreEngine, CoreEngineActor, ditto::DITTO_IMPORT_BATCH_ROWS};
use common::TempDirGuard;
use rusqlite::{Connection, params};
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn encode_utf16_nul(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((s.len() + 1) * 2);
    for u in s.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn write_ditto_db(path: &Path, groups: &[&str], clips: &[(Option<i64>, &str, bool)]) -> TestResult {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "CREATE TABLE Main (
            lID INTEGER PRIMARY KEY,
            lDate INTEGER,
            mText TEXT,
            lShortCut INTEGER DEFAULT 0,
            lDontAutoDelete INTEGER DEFAULT 0,
            QuickPasteText TEXT DEFAULT '',
            bIsGroup INTEGER DEFAULT 0,
            lParentID INTEGER DEFAULT -1
        );
        CREATE TABLE Data (
            lID INTEGER PRIMARY KEY AUTOINCREMENT,
            lParentID INTEGER,
            strClipBoardFormat TEXT,
            ooData BLOB
        );",
    )?;
    let mut next_id = 1i64;
    for g in groups {
        conn.execute(
            "INSERT INTO Main (lID, lDate, mText, bIsGroup, lParentID) VALUES (?1, ?2, ?3, 1, -1)",
            params![next_id, 1_730_000_000 + next_id, g],
        )?;
        next_id += 1;
    }
    for (parent, text, supported) in clips {
        let id = next_id;
        next_id += 1;
        let main_text = if *supported { *text } else { "" };
        conn.execute(
            "INSERT INTO Main (lID, lDate, mText, bIsGroup, lParentID) VALUES (?1, ?2, ?3, 0, ?4)",
            params![id, 1_730_001_000 + id, main_text, parent.unwrap_or(-1)],
        )?;
        if *supported {
            conn.execute(
                "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (?1, 'CF_UNICODETEXT', ?2)",
                params![id, encode_utf16_nul(text)],
            )?;
        } else {
            conn.execute(
                "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (?1, 'CF_UNKNOWN_CUSTOM_FMT', ?2)",
                params![id, vec![1u8, 2, 3, 4]],
            )?;
        }
    }
    Ok(())
}

/// Multi-batch import with groups, duplicates, and unsupported rows: injects a mid-batch write
/// failure on clip batch 2 and proves batch 1 stays committed once, batch 2 rolls back atomically,
/// progress separates scanned rows from committed rows, replay is rejected, and the source handle
/// is released.
#[test]
fn ditto_batch_two_failure_preserves_batch_one_rolls_back_atomically_and_releases_handle()
-> TestResult {
    let dir = TempDirGuard::new("ditto_batch_two_failure")?;
    let db_path = dir.path().join("history.db");
    let ditto_path = dir.path().join("Ditto_fail2.db");

    // 1 group + (DITTO_IMPORT_BATCH_ROWS + 20) clips where batch 1 includes 4 duplicates and 2
    // unsupported rows so `processed` strictly differs from `committed_items`.
    let mut clips: Vec<(Option<i64>, String, bool)> = Vec::new();
    for i in 0..(DITTO_IMPORT_BATCH_ROWS - 6) {
        clips.push((Some(1), format!("batch1-unique-{i:03}"), true));
    }
    for _ in 0..4 {
        clips.push((Some(1), "batch1-unique-000".to_owned(), true));
    }
    for i in 0..2 {
        clips.push((Some(1), format!("batch1-unsupported-{i}"), false));
    }
    for i in 0..20 {
        clips.push((Some(1), format!("batch2-unique-{i:03}"), true));
    }
    let clip_refs: Vec<(Option<i64>, &str, bool)> =
        clips.iter().map(|(p, t, s)| (*p, t.as_str(), *s)).collect();
    write_ditto_db(&ditto_path, &["WorkGroup"], &clip_refs)?;

    let (store, vault) = open_services(dir.path())?;
    let engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let actor = CoreEngineActor::spawn(engine)?;
    let mut job: Box<dyn DittoImportRun> = Box::new(actor.begin_ditto_import(&ditto_path)?);

    // Step 0: groups batch commits cleanly and advances data_revision.
    let initial_rev = actor.current_snapshot().data_revision.0;
    let r0 = job.step();
    assert_eq!(r0.batch_index, 0);
    assert_eq!(r0.committed_batches, 1);
    let rev0 = match &r0.outcome {
        WriteOutcome::Committed {
            data_revision,
            value:
                DittoImportStep::Progress {
                    processed,
                    total,
                    remaining,
                    committed_items,
                    committed_groups,
                    ..
                },
            ..
        } => {
            assert_eq!(*processed, 0);
            assert_eq!(*total, clips.len());
            assert_eq!(*remaining, clips.len());
            assert_eq!(*committed_items, 0);
            assert_eq!(*committed_groups, 1);
            assert!(data_revision.0 > initial_rev);
            data_revision.0
        }
        other => return Err(format!("expected Committed groups batch, got {other:?}").into()),
    };

    // Step 1: clip batch 1 commits atomically with distinct processed vs committed_items.
    let r1 = job.step();
    assert_eq!(r1.batch_index, 1);
    assert_eq!(r1.committed_batches, 2);
    match &r1.outcome {
        WriteOutcome::Committed {
            data_revision,
            value:
                DittoImportStep::Progress {
                    processed,
                    total,
                    remaining,
                    committed_items,
                    committed_groups,
                    skipped_duplicates,
                    skipped_unsupported,
                },
            ..
        } => {
            assert_eq!(*processed, DITTO_IMPORT_BATCH_ROWS);
            assert_eq!(*total, clips.len());
            assert_eq!(*remaining, 20);
            assert_eq!(*committed_items, DITTO_IMPORT_BATCH_ROWS - 6);
            assert_eq!(*committed_groups, 1);
            assert_eq!(*skipped_duplicates, 4);
            assert_eq!(*skipped_unsupported, 2);
            assert!(data_revision.0 > rev0);
        }
        other => return Err(format!("expected Committed clip batch 1, got {other:?}").into()),
    }
    let expected_committed = u64::try_from(DITTO_IMPORT_BATCH_ROWS - 6)?;
    assert_eq!(store.clips().total_count()?, expected_committed);

    // Inject mid-batch failure on the 5th clip of batch 2 so rows 0..4 of batch 2 must roll back.
    {
        let raw = Connection::open(&db_path)?;
        raw.execute_batch(
            "CREATE TRIGGER fail_mid_batch_two
             BEFORE INSERT ON clip_items
             WHEN NEW.search_text = 'batch2-unique-005'
             BEGIN
                 SELECT RAISE(ABORT, 'injected_mid_batch_2_failure');
             END;",
        )?;
    }

    let r2 = job.step();
    assert_eq!(r2.batch_index, 2);
    assert_eq!(r2.committed_batches, 2);
    assert!(
        matches!(r2.outcome, WriteOutcome::NotCommitted { .. }),
        "mid-batch 2 failure must return NotCommitted, got {:?}",
        r2.outcome
    );

    // Batch 2 rolled back atomically: zero partial rows from batch 2 exist, batch 1 stays intact.
    assert_eq!(store.clips().total_count()?, expected_committed);
    assert_eq!(store.taxonomy().list_groups()?.len(), 1);

    // Subsequent step rejects without replaying batch 0 or batch 1.
    let replay = job.step();
    assert!(matches!(replay.outcome, WriteOutcome::Rejected { .. }));
    assert_eq!(store.clips().total_count()?, expected_committed);

    // Source SQLite handle was released immediately on failure (file can be deleted on Windows).
    std::fs::remove_file(&ditto_path)?;
    assert!(!ditto_path.exists());

    actor.shutdown();
    Ok(())
}

/// Post-commit projection rebuild failure, mid-import cancellation, cold restart continuation,
/// and actor-disconnect UnknownOutcome semantics.
#[test]
fn ditto_projection_pending_cancel_cold_restart_and_unknown_outcome_boundaries() -> TestResult {
    // 1. Mid-import cancellation preserves batch 1, reports exact remaining rows, releases handle,
    //    and cold-restarting the engine resumes idempotently without duplicating batch 1.
    {
        let dir = TempDirGuard::new("ditto_cancel_and_restart")?;
        let ditto_path = dir.path().join("Ditto_cancel.db");
        let clips: Vec<(Option<i64>, String, bool)> = (0..150)
            .map(|i| (None, format!("cancel-restart-clip-{i:03}"), true))
            .collect();
        let clip_refs: Vec<(Option<i64>, &str, bool)> =
            clips.iter().map(|(p, t, s)| (*p, t.as_str(), *s)).collect();
        write_ditto_db(&ditto_path, &[], &clip_refs)?;

        let (store, vault) = open_services(dir.path())?;
        let engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
        let actor = CoreEngineActor::spawn(engine)?;
        let mut job: Box<dyn DittoImportRun> = Box::new(actor.begin_ditto_import(&ditto_path)?);

        // Groups step + clip batch 1 (64 clips).
        assert!(job.step().outcome.is_committed());
        assert!(job.step().outcome.is_committed());
        assert_eq!(
            store.clips().total_count()?,
            u64::try_from(DITTO_IMPORT_BATCH_ROWS)?
        );

        let cancelled = job.cancel();
        assert_eq!(cancelled.committed_batches, 2);
        match cancelled.outcome {
            WriteOutcome::Committed {
                value:
                    DittoImportStep::Cancelled {
                        stats,
                        processed,
                        total,
                        remaining,
                    },
                ..
            } => {
                assert_eq!(stats.imported_items, DITTO_IMPORT_BATCH_ROWS);
                assert_eq!(processed, DITTO_IMPORT_BATCH_ROWS);
                assert_eq!(total, 150);
                assert_eq!(remaining, 150 - DITTO_IMPORT_BATCH_ROWS);
            }
            other => return Err(format!("expected Committed Cancelled, got {other:?}").into()),
        }
        assert!(matches!(job.step().outcome, WriteOutcome::Rejected { .. }));
        assert!(matches!(
            job.cancel().outcome,
            WriteOutcome::Rejected { .. }
        ));
        actor.shutdown();

        // Cold restart on the same data root and re-run Ditto import from the same source.
        let (store2, vault2) = open_services(dir.path())?;
        let engine2 = CoreEngine::new(store2.clone(), vault2, AppConfig::default())?;
        let actor2 = CoreEngineActor::spawn(engine2)?;
        let mut job2: Box<dyn DittoImportRun> = Box::new(actor2.begin_ditto_import(&ditto_path)?);
        let final_stats = loop {
            let r = job2.step();
            match r.outcome {
                WriteOutcome::Committed {
                    value: DittoImportStep::Progress { .. },
                    ..
                } => {}
                WriteOutcome::Committed {
                    value: DittoImportStep::Finished(stats),
                    ..
                } => break stats,
                other => return Err(format!("unexpected restart step: {other:?}").into()),
            }
        };
        assert_eq!(final_stats.skipped_duplicates, DITTO_IMPORT_BATCH_ROWS);
        assert_eq!(final_stats.imported_items, 150 - DITTO_IMPORT_BATCH_ROWS);
        assert_eq!(store2.clips().total_count()?, 150);
        // Handle released cleanly.
        std::fs::remove_file(&ditto_path)?;
        actor2.shutdown();
    }

    // 2. Post-commit projection rebuild failure returns CommittedProjectionPending without
    //    rewriting already-committed batches.
    {
        let dir = TempDirGuard::new("ditto_proj_pending")?;
        let db_path = dir.path().join("history.db");
        let ditto_path = dir.path().join("Ditto_proj.db");
        write_ditto_db(
            &ditto_path,
            &[],
            &[(None, "proj-clip-1", true), (None, "proj-clip-2", true)],
        )?;
        let (store, vault) = open_services(dir.path())?;
        let engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
        let actor = CoreEngineActor::spawn(engine)?;
        let mut job: Box<dyn DittoImportRun> = Box::new(actor.begin_ditto_import(&ditto_path)?);

        assert!(job.step().outcome.is_committed()); // groups
        assert!(job.step().outcome.is_committed()); // 2 clips
        let oplog_before_finish = store.sync_oplog().list_sync_oplog_since(0, 100)?.len();

        // Hide `tags` table right before the finalizing step so projection rebuild fails.
        let raw = Connection::open(&db_path)?;
        raw.execute_batch("ALTER TABLE tags RENAME TO tags_hidden;")?;
        let fin = job.step();
        assert!(
            fin.outcome.needs_projection_rebuild(),
            "projection failure on finish must return CommittedProjectionPending, got {:?}",
            fin.outcome
        );
        match &fin.outcome {
            WriteOutcome::CommittedProjectionPending {
                value: DittoImportStep::Finished(stats),
                ..
            } => assert_eq!(stats.imported_items, 2),
            other => return Err(format!("unexpected finish outcome: {other:?}").into()),
        }

        // Restore table and rebuild projections only; zero duplicate business writes occur.
        raw.execute_batch("ALTER TABLE tags_hidden RENAME TO tags;")?;
        let _ = actor.rebuild_projections()?;
        assert_eq!(
            store.sync_oplog().list_sync_oplog_since(0, 100)?.len(),
            oplog_before_finish
        );
        assert_eq!(store.clips().total_count()?, 2);
        actor.shutdown();
    }

    // 3. Actor shutdown before a batch completes returns explicit UnknownOutcome.
    {
        let dir = TempDirGuard::new("ditto_unknown_outcome")?;
        let ditto_path = dir.path().join("Ditto_unknown.db");
        write_ditto_db(&ditto_path, &[], &[(None, "unknown-clip-1", true)])?;
        let (store, vault) = open_services(dir.path())?;
        let engine = CoreEngine::new(store, vault, AppConfig::default())?;
        let actor = CoreEngineActor::spawn(engine)?;
        let mut job: Box<dyn DittoImportRun> = Box::new(actor.begin_ditto_import(&ditto_path)?);
        actor.shutdown();
        let rec = job.step();
        assert!(
            matches!(rec.outcome, WriteOutcome::UnknownOutcome { .. }),
            "actor disconnect must surface UnknownOutcome, got {:?}",
            rec.outcome
        );
    }

    Ok(())
}

/// Normal import, empty source, corrupt source, duplicate source, and partial-tail batch share
/// the single `DittoImportRun` receipt pipeline and release file handles upon completion.
#[test]
fn ditto_empty_corrupt_duplicate_and_partial_tail_share_single_receipt_pipeline() -> TestResult {
    let dir = TempDirGuard::new("ditto_edge_inputs")?;
    let (store, vault) = open_services(dir.path())?;
    let engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let actor = CoreEngineActor::spawn(engine)?;

    // 1. Corrupt source file fails cleanly at open.
    let corrupt_path = dir.path().join("corrupt.db");
    std::fs::write(&corrupt_path, b"not a valid sqlite database header")?;
    assert!(actor.begin_ditto_import(&corrupt_path).is_err());
    std::fs::remove_file(&corrupt_path)?;

    // 2. Empty Ditto source completes cleanly with 0 imported items and releases handle.
    let empty_path = dir.path().join("empty.db");
    write_ditto_db(&empty_path, &[], &[])?;
    let mut empty_job: Box<dyn DittoImportRun> = Box::new(actor.begin_ditto_import(&empty_path)?);
    assert!(empty_job.step().outcome.is_committed()); // empty groups step
    let empty_fin = empty_job.step();
    match empty_fin.outcome {
        WriteOutcome::Committed {
            value: DittoImportStep::Finished(stats),
            ..
        } => {
            assert_eq!(stats.imported_items, 0);
            assert_eq!(stats.groups_created, 0);
        }
        other => return Err(format!("expected clean empty finish, got {other:?}").into()),
    }
    std::fs::remove_file(&empty_path)?;

    // 3. Partial-tail batch (DITTO_IMPORT_BATCH_ROWS + 7) + duplicate re-run.
    let tail_total = DITTO_IMPORT_BATCH_ROWS + 7;
    let tail_path = dir.path().join("partial_tail.db");
    let clips: Vec<(Option<i64>, String, bool)> = (0..tail_total)
        .map(|i| (None, format!("tail-clip-{i:03}"), true))
        .collect();
    let clip_refs: Vec<(Option<i64>, &str, bool)> =
        clips.iter().map(|(p, t, s)| (*p, t.as_str(), *s)).collect();
    write_ditto_db(&tail_path, &[], &clip_refs)?;

    let mut tail_job: Box<dyn DittoImportRun> = Box::new(actor.begin_ditto_import(&tail_path)?);
    let mut batch_steps = 0usize;
    let stats_1 = loop {
        let r = tail_job.step();
        match r.outcome {
            WriteOutcome::Committed {
                value: DittoImportStep::Progress { .. },
                ..
            } => batch_steps += 1,
            WriteOutcome::Committed {
                value: DittoImportStep::Finished(stats),
                ..
            } => break stats,
            other => return Err(format!("unexpected tail step: {other:?}").into()),
        }
    };
    // 1 groups step + 1 full clip batch (64) + 1 partial tail clip batch (7) = 3 progress steps.
    assert_eq!(batch_steps, 3);
    assert_eq!(stats_1.imported_items, tail_total);
    assert_eq!(store.clips().total_count()?, u64::try_from(tail_total)?);

    // Re-running the same file skips all items as duplicates cleanly.
    let mut dup_job: Box<dyn DittoImportRun> = Box::new(actor.begin_ditto_import(&tail_path)?);
    let stats_2 = loop {
        let r = dup_job.step();
        match r.outcome {
            WriteOutcome::Committed {
                value: DittoImportStep::Progress { .. },
                ..
            } => {}
            WriteOutcome::Committed {
                value: DittoImportStep::Finished(stats),
                ..
            } => break stats,
            other => return Err(format!("unexpected dup step: {other:?}").into()),
        }
    };
    assert_eq!(stats_2.imported_items, 0);
    assert_eq!(stats_2.skipped_duplicates, tail_total);
    assert_eq!(store.clips().total_count()?, u64::try_from(tail_total)?);
    std::fs::remove_file(&tail_path)?;

    actor.shutdown();
    Ok(())
}
