//! The incremental Ditto import applies bounded batches so other engine commands run between
//! them, reports monotonic progress, and publishes the imported clips when it finishes.

mod common;
#[path = "common/services.rs"]
mod services;

use common::TempDirGuard;
use services::open_services;

use cbx_domain::{
    AppConfig, DittoImportRun, DittoImportStep, FilterTab, ViewFilterState, WriteOutcome,
};
use cbx_engine::{CoreEngine, CoreEngineActor, DittoImportJob};
use rusqlite::{Connection, params};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CLIPS: usize = 200;

fn write_ditto_fixture(path: &std::path::Path) -> TestResult {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "CREATE TABLE Main (lID INTEGER PRIMARY KEY, lDate INTEGER, mText TEXT, bIsGroup INTEGER, lParentID INTEGER);
         CREATE TABLE Data (lID INTEGER PRIMARY KEY AUTOINCREMENT, lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);",
    )?;
    for i in 0..CLIPS {
        let id = i64::try_from(i)? + 1;
        let text = format!("ditto batch clip {i}");
        conn.execute(
            "INSERT INTO Main (lID, lDate, mText, bIsGroup, lParentID) VALUES (?1, ?2, ?3, 0, -1)",
            params![id, 1_730_000_000 + id, text],
        )?;
        let mut utf16 = Vec::new();
        for u in text.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        utf16.extend_from_slice(&0u16.to_le_bytes());
        conn.execute(
            "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (?1, 'CF_UNICODETEXT', ?2)",
            params![id, utf16],
        )?;
    }
    Ok(())
}

fn query_filter() -> ViewFilterState {
    ViewFilterState {
        active_tab: FilterTab::All,
        active_group_id: None,
        search_query: String::new(),
        active_app: None,
        limit: 50,
    }
}

#[test]
fn counterexample_engine_commands_run_between_ditto_import_batches() -> TestResult {
    let dir = TempDirGuard::new("ditto_import_job")?;
    let ditto_path = dir.path().join("Ditto.db");
    write_ditto_fixture(&ditto_path)?;
    let (history, vault) = open_services(dir.path())?;
    let engine = CoreEngine::with_options(history, vault, AppConfig::default(), 64, None)?;
    let actor = CoreEngineActor::spawn(engine)?;

    let mut job: DittoImportJob = actor.begin_ditto_import(&ditto_path)?;
    let mut last_processed = 0usize;
    let mut last_rev = 0u64;
    let mut progress_steps = 0usize;
    let mut queried_mid_import = false;
    let stats = loop {
        let receipt = job.step();
        match receipt.outcome {
            WriteOutcome::Committed {
                data_revision,
                value:
                    DittoImportStep::Progress {
                        processed,
                        total,
                        remaining,
                        committed_items,
                        ..
                    },
                ..
            } => {
                assert_eq!(total, CLIPS);
                assert_eq!(processed + remaining, total);
                assert!(processed >= last_processed, "progress went backwards");
                assert!(
                    data_revision.0 > last_rev,
                    "committed batch must advance authoritative data_revision"
                );
                assert_eq!(committed_items, processed);
                last_rev = data_revision.0;
                last_processed = processed;
                progress_steps += 1;
                if processed > 0 && processed < total && !queried_mid_import {
                    // A command issued mid-import completes before the import does.
                    actor.set_filter(query_filter())?;
                    queried_mid_import = true;
                }
            }
            WriteOutcome::Committed {
                value: DittoImportStep::Finished(stats),
                ..
            } => break stats,
            other => return Err(format!("unexpected Ditto batch outcome: {other:?}").into()),
        }
    };

    assert!(
        queried_mid_import,
        "the import never yielded the engine mid-way"
    );
    assert!(
        progress_steps > CLIPS / cbx_engine::ditto::DITTO_IMPORT_BATCH_ROWS,
        "the import ran in {progress_steps} steps; it must be split into bounded batches"
    );
    assert_eq!(last_processed, CLIPS);
    assert_eq!(stats.imported_items, CLIPS);
    assert_eq!(
        actor.current_snapshot().total_clip_count,
        u64::try_from(CLIPS)?
    );
    let replay = job.step();
    assert!(
        matches!(replay.outcome, WriteOutcome::Rejected { .. }),
        "a finished import must reject replay, got {:?}",
        replay.outcome
    );
    Ok(())
}
