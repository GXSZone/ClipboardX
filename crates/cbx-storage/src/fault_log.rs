//! Best-effort failure logging helpers for non-fatal cleanup and maintenance operations.
//!
//! These helpers replace silent `let _ =` / `.ok();` discards on cleanup paths so that a
//! failure to remove a temporary file, roll back a failed initialization, or run a SQLite
//! maintenance pragma is still observable in logs without changing the caller's control flow.

use std::io::ErrorKind;
use std::path::Path;

use cbx_model::{DiskReclaimOutcome, StorageError};

/// Logs a failed best-effort disk-space reclaim with its operation context.
pub(crate) fn reclaim(result: Result<DiskReclaimOutcome, StorageError>, context: &str) {
    if let Err(err) = result {
        tracing::warn!(error = %err, context, "best-effort disk reclaim failed");
    }
}

/// Logs a failed best-effort SQLite maintenance statement; the caller keeps its control flow.
pub(crate) fn sql(result: rusqlite::Result<()>, context: &str) {
    if let Err(err) = result {
        tracing::warn!(error = %err, context, "best-effort SQLite maintenance statement failed");
    }
}

/// Logs a failed best-effort file removal, ignoring an already-absent path.
pub(crate) fn remove_file(path: &Path, context: &str) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != ErrorKind::NotFound
    {
        tracing::warn!(error = %err, path = %path.display(), context, "best-effort file removal failed");
    }
}

/// Checkpoints committed WAL frames into `history.db` and truncates the WAL journal file;
/// logs a failure instead of discarding it. Used by the synchronous shutdown flush hook.
pub(crate) fn wal_checkpoint_truncate(conn: &rusqlite::Connection) {
    sql(
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);"),
        "history wal_checkpoint(TRUNCATE)",
    );
}
