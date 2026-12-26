//! Characterization tests locking `E2eeSyncCoordinator` stage boundaries ahead of any
//! future split of `cbx-sync/src/engine.rs` into per-stage modules. Additive tests only.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cbx_domain::NewFormatRecord;
use cbx_domain::SyncDirection;
use cbx_domain::{BlobStorePort, CANONICAL_MIME_TEXT_PLAIN, ClipKind, FilterTab, SmartSubtype};
use cbx_storage::{BlobStore, HistoryStore, NewClipRecord, sha256_hex};
use cbx_sync::{
    E2eeSyncCoordinator, InMemorySyncTransport, LocalSyncSnapshot, PulledPeerBatch, SyncCommitPlan,
    SyncError, SyncNetworkPhaseResult, SyncRuntimeCache, compute_sync_scope_hash,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PASS: &[u8] = b"characterization-sync-passphrase";
const PUSHED_WM: &str = "sync_local_pushed_seq";
const PEER_WM_PREFIX: &str = "sync_remote_seq:";
const GROUP_REPLAY_WM: &str = "sync_group_clock_replay_pending";
const REPO_EPOCH_WM: &str = "sync_repo_epoch:current";

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "cbx_sync_char_{label}_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn open_device_store(dir: &TempDirGuard) -> Result<HistoryStore, Box<dyn std::error::Error>> {
    let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
    Ok(HistoryStore::open(&dir.path().join("history.db"), blobs)?)
}

fn text_record(text: &str, ts_ms: i64) -> NewClipRecord {
    NewClipRecord {
        content_hash: sha256_hex(text.as_bytes()),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: text.to_string(),
        search_text: text.to_string(),
        pinyin_index: String::new(),
        thumb_ref: None,
        meta_json: "{}".to_string(),
        source_app_name: Some("Editor".to_string()),
        source_app_id: None,
        byte_size: text.len() as u64,
        timestamp_ms: ts_ms,
        formats: vec![NewFormatRecord::canonical_inline(
            CANONICAL_MIME_TEXT_PLAIN,
            text.as_bytes().to_vec(),
        )],
    }
}

fn cache() -> SyncRuntimeCache {
    SyncRuntimeCache::for_scope(compute_sync_scope_hash(
        "https://dav.example.com/dav",
        "ClipboardX-Char",
    ))
}

fn summaries(store: &HistoryStore) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    Ok(store
        .clips()
        .query_summaries(FilterTab::All, None, "", 100)?
        .into_iter()
        .map(|s| s.preview_text)
        .collect())
}

// ---------------------------------------------------------------------------
// Stage 1: prepare_local_snapshot_for_direction
// ---------------------------------------------------------------------------

#[test]
fn characterization_prepare_snapshot_respects_direction_and_reset_watermarks() -> TestResult {
    let dir = TempDirGuard::new("prepare")?;
    let store = open_device_store(&dir)?;
    store
        .clips()
        .upsert_item(&text_record("snapshot item one", 1_000))?;
    store
        .clips()
        .upsert_item(&text_record("snapshot item two", 2_000))?;

    // Bidirectional: pending batches cover every local oplog event, peer watermarks are listed.
    let snap = E2eeSyncCoordinator::prepare_local_snapshot_for_direction(
        &store,
        Some("  Device-A  "),
        false,
        SyncDirection::Bidirectional,
    )?;
    assert_eq!(snap.local_node_id, store.sync_oplog().local_sync_node_id()?);
    assert_eq!(
        snap.device_name.as_deref(),
        Some("Device-A"),
        "device name is trimmed"
    );
    assert_eq!(snap.local_pushed_seq, 0);
    assert!(!snap.reset_watermarks);
    assert!(
        !snap.pending_batches.is_empty(),
        "local oplog events are staged"
    );
    let staged_events: usize = snap.pending_batches.iter().map(|b| b.events.len()).sum();
    assert_eq!(staged_events, 2, "both inserts are staged as upsert events");
    let mut cursor = 0i64;
    for batch in &snap.pending_batches {
        assert_eq!(batch.prev_seq, cursor, "batches chain without gaps");
        assert!(batch.max_seq >= batch.prev_seq);
        cursor = batch.max_seq;
    }

    // Blank device names normalize to None.
    let blank = E2eeSyncCoordinator::prepare_local_snapshot(&store, Some("   "), false)?;
    assert_eq!(blank.device_name, None);

    // PullOnly: no local push batches are exported.
    let pull_only = E2eeSyncCoordinator::prepare_local_snapshot_for_direction(
        &store,
        None,
        false,
        SyncDirection::PullOnly,
    )?;
    assert!(pull_only.pending_batches.is_empty());
    assert!(pull_only.trailing_empty_max_seq.is_none());

    // PushOnly: peer watermarks are not loaded and group-clock replay is disabled.
    store
        .sync_oplog()
        .set_sync_watermark(&format!("{PEER_WM_PREFIX}peer-x"), 7)?;
    store.sync_oplog().set_sync_watermark(GROUP_REPLAY_WM, 1)?;
    let push_only = E2eeSyncCoordinator::prepare_local_snapshot_for_direction(
        &store,
        None,
        false,
        SyncDirection::PushOnly,
    )?;
    assert!(push_only.peer_watermarks.is_empty());
    assert!(!push_only.replay_group_clocks);
    assert!(
        !push_only.pending_batches.is_empty(),
        "PushOnly still exports local batches"
    );

    // Bidirectional observes both the peer watermark and the pending group-clock replay flag.
    let bidir = E2eeSyncCoordinator::prepare_local_snapshot(&store, None, false)?;
    assert_eq!(bidir.peer_watermarks.get("peer-x"), Some(&7));
    assert!(bidir.replay_group_clocks);

    // reset_watermarks forces local_pushed_seq to zero and reloads every local event.
    store.sync_oplog().set_sync_watermark(PUSHED_WM, 99)?;
    let reset = E2eeSyncCoordinator::prepare_local_snapshot(&store, None, true)?;
    assert!(reset.reset_watermarks);
    assert_eq!(reset.local_pushed_seq, 0);
    assert!(reset.peer_watermarks.is_empty());
    assert!(
        reset
            .pending_batches
            .iter()
            .map(|b| b.events.len())
            .sum::<usize>()
            >= 2
    );
    Ok(())
}

#[test]
fn characterization_prepare_snapshot_honors_local_pushed_watermark_cursor() -> TestResult {
    let dir = TempDirGuard::new("cursor")?;
    let store = open_device_store(&dir)?;
    store
        .clips()
        .upsert_item(&text_record("cursor item one", 1_000))?;
    let snap1 = E2eeSyncCoordinator::prepare_local_snapshot(&store, None, false)?;
    let first_max = snap1.pending_batches.last().map(|b| b.max_seq).unwrap_or(0);
    assert!(first_max > 0);
    store
        .sync_oplog()
        .set_sync_watermark(PUSHED_WM, first_max)?;
    // Nothing new locally: no pending batches and no trailing empty batch.
    let idle = E2eeSyncCoordinator::prepare_local_snapshot(&store, None, false)?;
    assert!(idle.pending_batches.is_empty());
    assert_eq!(idle.local_pushed_seq, first_max);
    // A new local insert after the watermark produces exactly one new staged event.
    store
        .clips()
        .upsert_item(&text_record("cursor item two", 2_000))?;
    let snap2 = E2eeSyncCoordinator::prepare_local_snapshot(&store, None, false)?;
    assert_eq!(snap2.local_pushed_seq, first_max);
    assert_eq!(snap2.pending_batches.len(), 1);
    assert_eq!(snap2.pending_batches[0].prev_seq, first_max);
    assert_eq!(snap2.pending_batches[0].events.len(), 1);
    Ok(())
}

// ---------------------------------------------------------------------------
// Stage 2 + Stage 3: execute_network_stage -> commit_remote_stage
// ---------------------------------------------------------------------------

#[test]
fn characterization_staged_bidirectional_sync_commits_watermarks_and_pulls_peer_events()
-> TestResult {
    let dir_a = TempDirGuard::new("stage_a")?;
    let dir_b = TempDirGuard::new("stage_b")?;
    let store_a = open_device_store(&dir_a)?;
    let store_b = open_device_store(&dir_b)?;
    let transport = InMemorySyncTransport::new();

    store_a
        .clips()
        .upsert_item(&text_record("from device a", 1_000))?;
    store_b
        .clips()
        .upsert_item(&text_record("from device b", 2_000))?;

    // Device A: Stage 1 -> Stage 2 -> Stage 3 explicitly.
    let snap_a = E2eeSyncCoordinator::prepare_local_snapshot(&store_a, Some("Device-A"), false)?;
    assert!(!snap_a.pending_batches.is_empty());
    let mut cache_a = cache();
    let plan_a = match E2eeSyncCoordinator::execute_network_stage_cached(
        &snap_a,
        &transport,
        PASS,
        1_100,
        SyncDirection::Bidirectional,
        &mut cache_a,
    )? {
        SyncNetworkPhaseResult::ReadyToCommit(plan) => plan,
        SyncNetworkPhaseResult::NeedsFullRescan => {
            return Err("fresh repo must not request rescan".into());
        }
    };
    assert_eq!(plan_a.pushed_events, 1);
    assert!(plan_a.pushed_watermark_seq.is_some());
    assert!(plan_a.pulled_batches.is_empty(), "no peer has pushed yet");
    // Stage 2 is network-only: no local watermark was advanced before Stage 3.
    assert_eq!(store_a.sync_oplog().get_sync_watermark(PUSHED_WM)?, 0);
    let report_a = E2eeSyncCoordinator::commit_remote_stage(&store_a, plan_a, 1_100)?;
    assert_eq!(report_a.pushed_events, 1);
    assert_eq!(report_a.pulled_events, 0);
    let wm_a = store_a.sync_oplog().get_sync_watermark(PUSHED_WM)?;
    assert!(wm_a > 0, "Stage 3 advances the pushed watermark");
    assert!(store_a.sync_oplog().get_sync_watermark(REPO_EPOCH_WM)? > 0);

    // Device B: full cached sync pulls A's event.
    let mut cache_b = cache();
    let report_b = E2eeSyncCoordinator::sync_once_cached(
        &store_b,
        &transport,
        PASS,
        1_200,
        Some("Device-B"),
        SyncDirection::Bidirectional,
        &mut cache_b,
    )?;
    assert_eq!(report_b.pushed_events, 1);
    assert_eq!(report_b.pulled_events, 1);
    let texts_b = summaries(&store_b)?;
    assert!(texts_b.contains(&"from device a".to_string()));
    assert!(texts_b.contains(&"from device b".to_string()));
    let peer_wm_b = store_b
        .sync_oplog()
        .get_sync_watermark(&format!("{PEER_WM_PREFIX}{}", snap_a.local_node_id))?;
    assert!(peer_wm_b > 0, "Stage 3 records the pulled peer watermark");

    // Device A pulls B's event on the next cycle.
    let report_a2 = E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_300,
        Some("Device-A"),
        SyncDirection::Bidirectional,
        &mut cache_a,
    )?;
    assert_eq!(report_a2.pulled_events, 1);
    let texts_a = summaries(&store_a)?;
    assert!(texts_a.contains(&"from device b".to_string()));

    // Repeat cycle is idempotent: nothing new to push or pull.
    let idle = E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_400,
        Some("Device-A"),
        SyncDirection::Bidirectional,
        &mut cache_a,
    )?;
    assert_eq!(idle, Default::default());
    Ok(())
}

#[test]
fn characterization_push_only_skips_propfind_and_pull_while_pull_only_skips_push() -> TestResult {
    let dir_a = TempDirGuard::new("po_a")?;
    let dir_b = TempDirGuard::new("po_b")?;
    let store_a = open_device_store(&dir_a)?;
    let store_b = open_device_store(&dir_b)?;
    let transport = InMemorySyncTransport::new();
    let mut cache_a = cache();
    let mut cache_b = cache();

    store_a
        .clips()
        .upsert_item(&text_record("push only item", 1_000))?;
    let r1 = E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_010,
        Some("Dev-A"),
        SyncDirection::PushOnly,
        &mut cache_a,
    )?;
    assert_eq!(r1.pushed_events, 1);
    assert_eq!(r1.pulled_events, 0);
    assert_eq!(
        transport.propfind_call_count(),
        0,
        "PushOnly never issues PROPFIND"
    );

    // B pushes nothing (PushOnly with no local events) and must not pull A's item.
    transport.reset_call_counts();
    let r2 = E2eeSyncCoordinator::sync_once_cached(
        &store_b,
        &transport,
        PASS,
        1_020,
        Some("Dev-B"),
        SyncDirection::PushOnly,
        &mut cache_b,
    )?;
    assert_eq!(r2.pushed_events, 0);
    assert_eq!(r2.pulled_events, 0);
    assert_eq!(transport.propfind_call_count(), 0);
    assert!(summaries(&store_b)?.is_empty());

    // B now runs PullOnly: it downloads A's event and uploads nothing.
    transport.reset_call_counts();
    let r3 = E2eeSyncCoordinator::sync_once_cached(
        &store_b,
        &transport,
        PASS,
        1_030,
        Some("Dev-B"),
        SyncDirection::PullOnly,
        &mut cache_b,
    )?;
    assert_eq!(r3.pulled_events, 1);
    assert_eq!(r3.pushed_events, 0);
    assert!(summaries(&store_b)?.contains(&"push only item".to_string()));
    // A steady-state cached PushOnly no-op performs zero HTTP calls.
    transport.reset_call_counts();
    let noop = E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_040,
        Some("Dev-A"),
        SyncDirection::PushOnly,
        &mut cache_a,
    )?;
    assert_eq!(noop.pushed_events, 0);
    assert_eq!(
        transport.total_http_call_count(),
        0,
        "fast PushOnly no-op is network-free"
    );
    Ok(())
}

#[test]
fn characterization_wrong_passphrase_is_rejected_before_any_local_commit() -> TestResult {
    let dir_a = TempDirGuard::new("wrong_a")?;
    let dir_b = TempDirGuard::new("wrong_b")?;
    let store_a = open_device_store(&dir_a)?;
    let store_b = open_device_store(&dir_b)?;
    let transport = InMemorySyncTransport::new();
    let mut cache_a = cache();
    let mut cache_b = cache();
    store_a
        .clips()
        .upsert_item(&text_record("secret item", 1_000))?;
    E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_010,
        None,
        SyncDirection::PushOnly,
        &mut cache_a,
    )?;
    store_b
        .clips()
        .upsert_item(&text_record("b local item", 1_500))?;
    let before_wm = store_b.sync_oplog().get_sync_watermark(PUSHED_WM)?;
    let before_count = store_b.clips().total_count()?;
    let wrong = E2eeSyncCoordinator::sync_once_cached(
        &store_b,
        &transport,
        b"definitely-wrong-passphrase",
        1_600,
        None,
        SyncDirection::Bidirectional,
        &mut cache_b,
    );
    assert!(matches!(wrong, Err(SyncError::InvalidPassphrase(_))));
    assert_eq!(
        store_b.sync_oplog().get_sync_watermark(PUSHED_WM)?,
        before_wm
    );
    assert_eq!(store_b.clips().total_count()?, before_count);
    assert_eq!(summaries(&store_b)?, vec!["b local item".to_string()]);
    Ok(())
}

#[test]
fn characterization_remote_repo_wipe_triggers_single_rescan_and_repushes_local_state() -> TestResult
{
    let dir_a = TempDirGuard::new("wipe_a")?;
    let store_a = open_device_store(&dir_a)?;
    let transport = InMemorySyncTransport::new();
    let mut cache_a = cache();
    store_a
        .clips()
        .upsert_item(&text_record("survives wipe", 1_000))?;
    E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_010,
        Some("Dev-A"),
        SyncDirection::Bidirectional,
        &mut cache_a,
    )?;
    let epoch_before = store_a.sync_oplog().get_sync_watermark(REPO_EPOCH_WM)?;
    assert!(epoch_before > 0);
    assert!(transport.raw_file("manifest.cxs")?.is_some());

    // Wipe the whole remote repository; the next cycle must re-bootstrap and rescan from scratch.
    transport.clear_all();
    transport.reset_call_counts();
    let report = E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_020,
        Some("Dev-A"),
        SyncDirection::Bidirectional,
        &mut cache_a,
    )?;
    assert!(
        report.pushed_events >= 1,
        "local state is re-pushed after wipe"
    );
    assert!(transport.raw_file("manifest.cxs")?.is_some());
    assert!(transport.raw_file("key_check.cxs")?.is_some());
    Ok(())
}

// ---------------------------------------------------------------------------
// Stage 3 pure commit semantics
// ---------------------------------------------------------------------------

#[test]
fn characterization_commit_never_regresses_watermarks_and_counts_only_applied_events() -> TestResult
{
    let dir_a = TempDirGuard::new("commit_a")?;
    let dir_b = TempDirGuard::new("commit_b")?;
    let store_a = open_device_store(&dir_a)?;
    let store_b = open_device_store(&dir_b)?;
    let transport = InMemorySyncTransport::new();
    let mut cache_a = cache();
    store_a
        .clips()
        .upsert_item(&text_record("commit me", 1_000))?;
    E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_010,
        None,
        SyncDirection::PushOnly,
        &mut cache_a,
    )?;
    // Pull A's events into a plan via B's stage 2, then commit the same plan twice.
    let mut cache_b = cache();
    let snap_b = E2eeSyncCoordinator::prepare_local_snapshot(&store_b, None, false)?;
    let plan = match E2eeSyncCoordinator::execute_network_stage_cached(
        &snap_b,
        &transport,
        PASS,
        1_020,
        SyncDirection::Bidirectional,
        &mut cache_b,
    )? {
        SyncNetworkPhaseResult::ReadyToCommit(plan) => plan,
        SyncNetworkPhaseResult::NeedsFullRescan => return Err("unexpected rescan".into()),
    };
    assert_eq!(plan.pulled_batches.len(), 1);
    let first = E2eeSyncCoordinator::commit_remote_stage(&store_b, plan.clone(), 1_020)?;
    assert_eq!(first.pulled_events, 1);
    let peer_key = format!("{PEER_WM_PREFIX}{}", plan.pulled_batches[0].peer_node_id);
    let wm_after_first = store_b.sync_oplog().get_sync_watermark(&peer_key)?;
    assert_eq!(wm_after_first, plan.pulled_batches[0].max_seq);
    // Re-committing the identical plan is idempotent: zero newly applied events, watermark kept.
    let second = E2eeSyncCoordinator::commit_remote_stage(&store_b, plan, 1_030)?;
    assert_eq!(
        second.pulled_events, 0,
        "already-applied events are not counted again"
    );
    assert_eq!(
        store_b.sync_oplog().get_sync_watermark(&peer_key)?,
        wm_after_first
    );
    assert_eq!(store_b.clips().total_count()?, 1);

    // A plan with an older pushed watermark must not regress the stored watermark.
    let current_pushed = store_b.sync_oplog().get_sync_watermark(PUSHED_WM)?;
    store_b
        .sync_oplog()
        .set_sync_watermark(PUSHED_WM, current_pushed + 10)?;
    let newer = current_pushed + 10;
    let stale_plan = SyncCommitPlan {
        repo_epoch: store_b.sync_oplog().get_sync_watermark(REPO_EPOCH_WM)?,
        repo_reset: false,
        replayed_group_clocks: false,
        pushed_watermark_seq: Some(current_pushed + 1),
        pulled_batches: Vec::new(),
        replay_skipped_peers: std::collections::BTreeMap::new(),
        candidate_peer_fingerprints: std::collections::BTreeMap::new(),
        pushed_events: 0,
        pushed_blobs: 0,
        pulled_blobs: 0,
        truncated_by_budget: false,
    };
    let report = E2eeSyncCoordinator::commit_remote_stage(&store_b, stale_plan, 1_040)?;
    assert_eq!(report.pushed_events, 0);
    assert_eq!(store_b.sync_oplog().get_sync_watermark(PUSHED_WM)?, newer);
    Ok(())
}

#[test]
fn characterization_commit_repo_reset_zeroes_peer_watermarks_and_group_replay_flag() -> TestResult {
    let dir = TempDirGuard::new("commit_reset")?;
    let store = open_device_store(&dir)?;
    store
        .sync_oplog()
        .set_sync_watermark(&format!("{PEER_WM_PREFIX}peer-a"), 42)?;
    store
        .sync_oplog()
        .set_sync_watermark(&format!("{PEER_WM_PREFIX}peer-b"), 9)?;
    store.sync_oplog().set_sync_watermark(PUSHED_WM, 77)?;
    store.sync_oplog().set_sync_watermark(GROUP_REPLAY_WM, 1)?;

    let plan = SyncCommitPlan {
        repo_epoch: 123_456,
        repo_reset: true,
        replayed_group_clocks: true,
        pushed_watermark_seq: Some(5),
        pulled_batches: vec![PulledPeerBatch {
            peer_node_id: "peer-a".to_string(),
            max_seq: 3,
            events: Vec::new(),
            is_group_clock_replay: false,
        }],
        replay_skipped_peers: std::collections::BTreeMap::new(),
        candidate_peer_fingerprints: std::collections::BTreeMap::new(),
        pushed_events: 2,
        pushed_blobs: 1,
        pulled_blobs: 0,
        truncated_by_budget: false,
    };
    let report = E2eeSyncCoordinator::commit_remote_stage(&store, plan, 2_000)?;
    assert_eq!(report.pushed_events, 2);
    assert_eq!(report.pushed_blobs, 1);
    assert_eq!(report.pulled_events, 0);
    assert_eq!(
        store.sync_oplog().get_sync_watermark(REPO_EPOCH_WM)?,
        123_456
    );
    // Repo reset rewrites the pushed watermark to the plan value (even lower) and zeroes existing peers.
    assert_eq!(store.sync_oplog().get_sync_watermark(PUSHED_WM)?, 5);
    assert_eq!(
        store
            .sync_oplog()
            .get_sync_watermark(&format!("{PEER_WM_PREFIX}peer-b"))?,
        0
    );
    // A pulled batch for peer-a advances its watermark after the reset.
    assert_eq!(
        store
            .sync_oplog()
            .get_sync_watermark(&format!("{PEER_WM_PREFIX}peer-a"))?,
        3
    );
    assert_eq!(store.sync_oplog().get_sync_watermark(GROUP_REPLAY_WM)?, 0);
    Ok(())
}

#[test]
fn characterization_commit_applies_pulled_events_and_ignores_older_peer_batches() -> TestResult {
    let dir_a = TempDirGuard::new("events_a")?;
    let dir_b = TempDirGuard::new("events_b")?;
    let store_a = open_device_store(&dir_a)?;
    let store_b = open_device_store(&dir_b)?;
    let transport = InMemorySyncTransport::new();
    let mut cache_a = cache();
    store_a
        .clips()
        .upsert_item(&text_record("pulled event", 1_000))?;
    E2eeSyncCoordinator::sync_once_cached(
        &store_a,
        &transport,
        PASS,
        1_010,
        None,
        SyncDirection::PushOnly,
        &mut cache_a,
    )?;
    // Build a snapshot for B and fetch the plan.
    let snap = E2eeSyncCoordinator::prepare_local_snapshot(&store_b, None, false)?;
    let mut cache_b = cache();
    let plan = match E2eeSyncCoordinator::execute_network_stage_cached(
        &snap,
        &transport,
        PASS,
        1_020,
        SyncDirection::Bidirectional,
        &mut cache_b,
    )? {
        SyncNetworkPhaseResult::ReadyToCommit(plan) => plan,
        SyncNetworkPhaseResult::NeedsFullRescan => return Err("unexpected rescan".into()),
    };
    let peer = plan.pulled_batches[0].peer_node_id.clone();
    let max_seq = plan.pulled_batches[0].max_seq;
    // Pre-seed a higher peer watermark so the older batch must not regress it.
    store_b
        .sync_oplog()
        .set_sync_watermark(&format!("{PEER_WM_PREFIX}{peer}"), max_seq + 100)?;
    let report = E2eeSyncCoordinator::commit_remote_stage(&store_b, plan, 1_020)?;
    assert_eq!(
        report.pulled_events, 1,
        "events still apply even if the watermark is ahead"
    );
    assert_eq!(
        store_b
            .sync_oplog()
            .get_sync_watermark(&format!("{PEER_WM_PREFIX}{peer}"))?,
        max_seq + 100,
        "peer watermark never regresses"
    );
    assert!(summaries(&store_b)?.contains(&"pulled event".to_string()));
    Ok(())
}

#[test]
fn characterization_execute_network_stage_is_pure_and_leaves_local_store_untouched() -> TestResult {
    let dir = TempDirGuard::new("pure_stage")?;
    let store = open_device_store(&dir)?;
    let transport = InMemorySyncTransport::new();
    store
        .clips()
        .upsert_item(&text_record("pure stage item", 1_000))?;
    let snap: LocalSyncSnapshot = E2eeSyncCoordinator::prepare_local_snapshot(&store, None, false)?;
    let mut cache = SyncRuntimeCache::default();
    let result = E2eeSyncCoordinator::execute_network_stage_cached(
        &snap,
        &transport,
        PASS,
        1_100,
        SyncDirection::PushOnly,
        &mut cache,
    )?;
    let plan = match result {
        SyncNetworkPhaseResult::ReadyToCommit(plan) => plan,
        SyncNetworkPhaseResult::NeedsFullRescan => return Err("unexpected rescan".into()),
    };
    assert_eq!(plan.pushed_events, 1);
    // Stage 2 did not write local watermarks; only Stage 3 does.
    assert_eq!(store.sync_oplog().get_sync_watermark(PUSHED_WM)?, 0);
    assert_eq!(store.sync_oplog().get_sync_watermark(REPO_EPOCH_WM)?, 0);
    let report = E2eeSyncCoordinator::commit_remote_stage(&store, plan, 1_100)?;
    assert_eq!(report.pushed_events, 1);
    assert!(store.sync_oplog().get_sync_watermark(PUSHED_WM)? > 0);
    // Transport saw an upload but no PROPFIND in PushOnly mode.
    assert_eq!(transport.propfind_call_count(), 0);
    assert!(transport.put_call_count() > 0);
    Ok(())
}
