//! Bidirectional client-side E2EE incremental synchronization coordinator ([`E2eeSyncCoordinator`]).
//!
//! Coordinates zero-trust repository bootstrap (`repo_meta.json` + encrypted `key_check.cxs`),
//! dual-channel peer node discovery (encrypted `manifest.cxs` + WebDAV `PROPFIND` over `nodes/`),
//! CAS blob deduplication & encryption (`blobs/<sha256>.cxb`), and causal HLC oplog batch push/pull.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cbx_model::BlobStorePort;
use cbx_storage::{HistoryStore, SyncBatchEvent, collect_sync_batch_blob_hashes, sha256_hex};
use serde::{Deserialize, Serialize};

use crate::cache::{CachedNodeBatchDescriptor, CachedNodeFingerprint, SyncRuntimeCache};
use crate::e2ee::{
    E2EE_REPO_SALT_LEN, E2eeMasterKey, generate_repo_salt, open_e2ee_payload, seal_e2ee_payload,
};
use crate::error::SyncError;
use crate::webdav::{ConditionalGetResult, SyncTransport};

const REPO_PROTOCOL_VERSION: u32 = 1;
const REPO_META_PATH: &str = "repo_meta.json";
const KEY_CHECK_PATH: &str = "key_check.cxs";
const ROOT_MANIFEST_PATH: &str = "manifest.cxs";

const AAD_KEY_CHECK: &[u8] = b"meta:key_check";
const AAD_ROOT_MANIFEST: &[u8] = b"meta:manifest";
const KEY_CHECK_MAGIC: &str = "clipboardx-e2ee-key-check-v1";

const LOCAL_PUSHED_WATERMARK_KEY: &str = "sync_local_pushed_seq";
const LOCAL_REPO_SALT_WATERMARK_PREFIX: &str = "sync_repo_epoch:";
const REMOTE_PEER_WATERMARK_PREFIX: &str = "sync_remote_seq:";
const GROUP_CLOCK_REPLAY_PENDING_KEY: &str = "sync_group_clock_replay_pending";
const EXPORT_BATCH_LIMIT: usize = 200;
const MAX_SNAPSHOT_PUSH_BATCHES: usize = 512;
const MAX_UNCOMPACTED_NODE_BATCHES: usize = 32;
const COMPACT_OLDEST_BATCH_COUNT: usize = 16;
const MAX_COMPACTED_BATCH_EVENTS: usize = 4_000;

/// Direction of a single synchronization run so write-debounced uploads can execute lightweight
/// `PushOnly` transfers without issuing `PROPFIND`/peer pulls, while summon/periodic checks run
/// 1-RTT `PullOnly` probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncDirection {
    /// Push local changes (if any) and pull remote peer updates.
    #[default]
    Bidirectional,
    /// Push local incremental batches only; skip `PROPFIND` and all peer downloads.
    PushOnly,
    /// Pull remote peer updates only via 1-RTT `PROPFIND` fingerprint diffing.
    PullOnly,
}

/// Summary metrics emitted by a single [`E2eeSyncCoordinator`] synchronization cycle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRunReport {
    pub pushed_events: usize,
    pub pulled_events: usize,
    pub pushed_blobs: usize,
    pub pulled_blobs: usize,
}

/// Incremental local `sync_oplog` batch snapshotted in Stage 1 for off-actor encryption & upload.
#[derive(Debug, Clone)]
pub struct StagedPushBatch {
    pub prev_seq: i64,
    pub max_seq: i64,
    pub events: Vec<SyncBatchEvent>,
}

/// Read-only local synchronization state captured in Stage 1 so Stage 2 can execute Argon2id
/// key derivation and all WebDAV HTTP I/O completely off the single-writer engine thread.
pub struct LocalSyncSnapshot {
    pub local_node_id: String,
    pub device_name: Option<String>,
    pub stored_repo_epoch: i64,
    pub local_pushed_seq: i64,
    pub peer_watermarks: BTreeMap<String, i64>,
    pub pending_batches: Vec<StagedPushBatch>,
    pub trailing_empty_max_seq: Option<i64>,
    pub reset_watermarks: bool,
    pub replay_group_clocks: bool,
    pub blobs: Arc<dyn BlobStorePort>,
}

/// Decrypted remote peer oplog batch downloaded & verified in Stage 2 for Stage 3 SQLite commit.
#[derive(Debug, Clone)]
pub struct PulledPeerBatch {
    pub peer_node_id: String,
    pub max_seq: i64,
    pub events: Vec<SyncBatchEvent>,
}

/// Pure data commit plan produced by Stage 2 and applied atomically in Stage 3.
#[derive(Debug, Clone)]
pub struct SyncCommitPlan {
    pub repo_epoch: i64,
    pub repo_reset: bool,
    pub replayed_group_clocks: bool,
    pub pushed_watermark_seq: Option<i64>,
    pub pulled_batches: Vec<PulledPeerBatch>,
    pub pushed_events: usize,
    pub pushed_blobs: usize,
    pub pulled_blobs: usize,
}

/// Result of Stage 2 off-actor network synchronization.
pub enum SyncNetworkPhaseResult {
    /// Remote repository epoch changed or local manifest was wiped; caller should capture a fresh
    /// Stage 1 snapshot with `reset_watermarks = true` and re-run Stage 2 once.
    NeedsFullRescan,
    /// Network push and pull completed; ready for brief Stage 3 SQLite commit.
    ReadyToCommit(SyncCommitPlan),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RepoMeta {
    protocol_version: u32,
    repo_salt_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyCheckPayload {
    magic: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RootManifest {
    nodes: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NodeBatchDescriptor {
    prev_seq: i64,
    max_seq: i64,
    rel_path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct NodeManifest {
    node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_name: Option<String>,
    latest_seq: i64,
    batches: Vec<NodeBatchDescriptor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EncryptedBatchPayload {
    node_id: String,
    prev_seq: i64,
    max_seq: i64,
    created_at_ms: i64,
    events: Vec<SyncBatchEvent>,
}

/// Stateless orchestrator executing client-side E2EE push/pull synchronization against any
/// [`SyncTransport`].
pub struct E2eeSyncCoordinator;

impl E2eeSyncCoordinator {
    /// Executes one atomic push-then-pull E2EE synchronization cycle:
    /// 1. Bootstraps or validates `repo_meta.json` and verifies passphrase consistency via `key_check.cxs`.
    /// 2. Pushes local incremental `sync_oplog` batches and referenced CAS blobs under path-bound AEAD.
    /// 3. Discovers all peer node manifests, downloads missing CAS blobs, applies remote events in
    ///    causal HLC order without echo oplogs, and advances per-peer watermarks.
    pub fn sync_once(
        store: &HistoryStore,
        transport: &dyn SyncTransport,
        passphrase: &[u8],
        now_ms: i64,
    ) -> Result<SyncRunReport, SyncError> {
        Self::sync_once_with_device_name(store, transport, passphrase, now_ms, None)
    }

    /// Executes one atomic push-then-pull E2EE synchronization cycle, recording an optional
    /// human-readable `device_name` inside the encrypted local node manifest.
    pub fn sync_once_with_device_name(
        store: &HistoryStore,
        transport: &dyn SyncTransport,
        passphrase: &[u8],
        now_ms: i64,
        device_name: Option<&str>,
    ) -> Result<SyncRunReport, SyncError> {
        let mut ephemeral_cache = SyncRuntimeCache::default();
        Self::sync_once_cached(
            store,
            transport,
            passphrase,
            now_ms,
            device_name,
            SyncDirection::Bidirectional,
            &mut ephemeral_cache,
        )
    }

    /// Executes one E2EE synchronization cycle using a caller-owned [`SyncRuntimeCache`] and
    /// explicit [`SyncDirection`] (`PushOnly`, `PullOnly`, or `Bidirectional`) for zero-Argon2id,
    /// 1-RTT steady-state performance.
    pub fn sync_once_cached(
        store: &HistoryStore,
        transport: &dyn SyncTransport,
        passphrase: &[u8],
        now_ms: i64,
        device_name: Option<&str>,
        direction: SyncDirection,
        cache: &mut SyncRuntimeCache,
    ) -> Result<SyncRunReport, SyncError> {
        let snapshot =
            Self::prepare_local_snapshot_for_direction(store, device_name, false, direction)?;
        let plan = match Self::execute_network_stage_cached(
            &snapshot, transport, passphrase, now_ms, direction, cache,
        )? {
            SyncNetworkPhaseResult::ReadyToCommit(plan) => plan,
            SyncNetworkPhaseResult::NeedsFullRescan => {
                let reset_snapshot = Self::prepare_local_snapshot_for_direction(
                    store,
                    device_name,
                    true,
                    SyncDirection::Bidirectional,
                )?;
                match Self::execute_network_stage_cached(
                    &reset_snapshot,
                    transport,
                    passphrase,
                    now_ms,
                    SyncDirection::Bidirectional,
                    cache,
                )? {
                    SyncNetworkPhaseResult::ReadyToCommit(plan) => plan,
                    SyncNetworkPhaseResult::NeedsFullRescan => {
                        return Err(SyncError::Transport(
                            "remote sync repository reset unexpectedly during rescan".to_owned(),
                        ));
                    }
                }
            }
        };
        Self::commit_remote_stage(store, plan, now_ms)
    }

    /// Stage 1 (fast local SQLite read, zero network I/O): snapshots pending incremental
    /// `sync_oplog` batches, watermarks, and CAS blob store handle so Stage 2 can run completely
    /// off the single-writer engine thread.
    pub fn prepare_local_snapshot(
        store: &HistoryStore,
        device_name: Option<&str>,
        reset_watermarks: bool,
    ) -> Result<LocalSyncSnapshot, SyncError> {
        Self::prepare_local_snapshot_for_direction(
            store,
            device_name,
            reset_watermarks,
            SyncDirection::Bidirectional,
        )
    }

    /// Stage 1 variant tailored to [`SyncDirection`], skipping local `sync_oplog` export queries
    /// during steady-state `PullOnly` probes.
    pub fn prepare_local_snapshot_for_direction(
        store: &HistoryStore,
        device_name: Option<&str>,
        reset_watermarks: bool,
        direction: SyncDirection,
    ) -> Result<LocalSyncSnapshot, SyncError> {
        let local_node_id = store.sync_oplog().local_sync_node_id()?;
        let repo_epoch_key = format!("{LOCAL_REPO_SALT_WATERMARK_PREFIX}current");
        let stored_repo_epoch = store.sync_oplog().get_sync_watermark(&repo_epoch_key)?;
        let local_pushed_seq = if reset_watermarks {
            0
        } else {
            store
                .sync_oplog()
                .get_sync_watermark(LOCAL_PUSHED_WATERMARK_KEY)?
        };
        let peer_watermarks = if reset_watermarks || direction == SyncDirection::PushOnly {
            BTreeMap::new()
        } else {
            store
                .sync_oplog()
                .list_sync_watermarks_with_prefix(REMOTE_PEER_WATERMARK_PREFIX)?
        };

        let mut pending_batches = Vec::new();
        let mut trailing_empty_max_seq = None;
        if direction != SyncDirection::PullOnly || reset_watermarks {
            let mut cursor = local_pushed_seq;
            for _ in 0..MAX_SNAPSHOT_PUSH_BATCHES {
                let (events, batch_max_seq) = store
                    .sync_oplog()
                    .export_sync_events_since(cursor, EXPORT_BATCH_LIMIT)?;
                if events.is_empty() {
                    if batch_max_seq > cursor {
                        trailing_empty_max_seq = Some(batch_max_seq);
                    }
                    break;
                }
                pending_batches.push(StagedPushBatch {
                    prev_seq: cursor,
                    max_seq: batch_max_seq,
                    events,
                });
                cursor = batch_max_seq;
            }
        }

        let replay_group_clocks = direction != SyncDirection::PushOnly
            && store
                .sync_oplog()
                .get_sync_watermark(GROUP_CLOCK_REPLAY_PENDING_KEY)?
                > 0;

        let normalized_device_name = device_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        Ok(LocalSyncSnapshot {
            local_node_id,
            device_name: normalized_device_name,
            stored_repo_epoch,
            local_pushed_seq,
            peer_watermarks,
            pending_batches,
            trailing_empty_max_seq,
            reset_watermarks,
            replay_group_clocks,
            blobs: Arc::clone(store.blobs()),
        })
    }

    /// Stage 2 (off-actor background network & crypto, zero SQLite locks): executes Argon2id
    /// derivation, repository verification, encrypted blob/batch upload, peer discovery, and
    /// remote batch download/decryption + CAS blob staging.
    pub fn execute_network_stage(
        snapshot: &LocalSyncSnapshot,
        transport: &dyn SyncTransport,
        passphrase: &[u8],
        now_ms: i64,
    ) -> Result<SyncNetworkPhaseResult, SyncError> {
        let mut ephemeral_cache = SyncRuntimeCache::default();
        Self::execute_network_stage_cached(
            snapshot,
            transport,
            passphrase,
            now_ms,
            SyncDirection::Bidirectional,
            &mut ephemeral_cache,
        )
    }

    /// Stage 2 variant backed by [`SyncRuntimeCache`] and [`SyncDirection`]:
    /// - Reuses verified [`E2eeMasterKey`] (0 Argon2id calls in steady state).
    /// - Skips `4 × MKCOL`, `repo_meta.json`, `key_check.cxs`, `manifest.cxs`, and unchanged peer
    ///   `nodes/<peer>.cxs` downloads via 1-RTT `PROPFIND` fingerprint diffing + `If-None-Match`.
    /// - Automatically invalidates cache and falls back to full verification if the remote
    ///   repository was wiped, re-salted, or returns `AuthenticationFailed`.
    pub fn execute_network_stage_cached(
        snapshot: &LocalSyncSnapshot,
        transport: &dyn SyncTransport,
        passphrase: &[u8],
        now_ms: i64,
        direction: SyncDirection,
        cache: &mut SyncRuntimeCache,
    ) -> Result<SyncNetworkPhaseResult, SyncError> {
        if snapshot.reset_watermarks {
            cache.invalidate_for_reverify();
        }

        for attempt in 0..2 {
            let using_cached_session = attempt == 0
                && !snapshot.reset_watermarks
                && cache.persisted.dirs_ensured
                && cache.matching_verified_key(passphrase).is_some();

            let outcome = execute_network_stage_attempt(
                &NetworkAttemptCtx {
                    snapshot,
                    transport,
                    passphrase,
                    now_ms,
                    direction,
                    using_cached_session,
                },
                cache,
            );

            match outcome {
                Ok(StageAttemptOutcome::Done(result)) => return Ok(result),
                Ok(StageAttemptOutcome::RetryAfterInvalidate) if using_cached_session => {
                    cache.invalidate_for_reverify();
                    continue;
                }
                Ok(StageAttemptOutcome::RetryAfterInvalidate) => {
                    return Ok(SyncNetworkPhaseResult::NeedsFullRescan);
                }
                Err(SyncError::AuthenticationFailed(_)) if using_cached_session => {
                    cache.invalidate_for_reverify();
                    continue;
                }
                Err(err) => return Err(err),
            }
        }

        Err(SyncError::Transport(
            "sync network stage exhausted cache revalidation retries".to_owned(),
        ))
    }

    /// Stage 3 (fast local SQLite commit, zero network I/O): advances only the snapshotted pushed
    /// watermark (preserving any local mutations captured while Stage 2 was in flight), applies
    /// decrypted peer batches in causal HLC order, and updates peer watermarks.
    pub fn commit_remote_stage(
        store: &HistoryStore,
        plan: SyncCommitPlan,
        now_ms: i64,
    ) -> Result<SyncRunReport, SyncError> {
        let repo_epoch_key = format!("{LOCAL_REPO_SALT_WATERMARK_PREFIX}current");
        store
            .sync_oplog()
            .set_sync_watermark(&repo_epoch_key, plan.repo_epoch)?;

        if plan.repo_reset {
            let existing_peers = store
                .sync_oplog()
                .list_sync_watermarks_with_prefix(REMOTE_PEER_WATERMARK_PREFIX)?;
            for peer_id in existing_peers.keys() {
                let wm_key = format!("{REMOTE_PEER_WATERMARK_PREFIX}{peer_id}");
                store.sync_oplog().set_sync_watermark(&wm_key, 0)?;
            }
            store.sync_oplog().set_sync_watermark(
                LOCAL_PUSHED_WATERMARK_KEY,
                plan.pushed_watermark_seq.unwrap_or(0),
            )?;
        } else if let Some(pushed_seq) = plan.pushed_watermark_seq {
            let current_pushed = store
                .sync_oplog()
                .get_sync_watermark(LOCAL_PUSHED_WATERMARK_KEY)?;
            if pushed_seq > current_pushed {
                store
                    .sync_oplog()
                    .set_sync_watermark(LOCAL_PUSHED_WATERMARK_KEY, pushed_seq)?;
            }
        }

        let mut pulled_events = 0usize;
        for batch in plan.pulled_batches {
            for ev in &batch.events {
                if store.sync_oplog().apply_remote_sync_event(ev, now_ms)? {
                    pulled_events += 1;
                }
            }
            let wm_key = format!("{REMOTE_PEER_WATERMARK_PREFIX}{}", batch.peer_node_id);
            let current_peer_seq = store.sync_oplog().get_sync_watermark(&wm_key)?;
            if batch.max_seq > current_peer_seq || plan.repo_reset {
                store
                    .sync_oplog()
                    .set_sync_watermark(&wm_key, batch.max_seq)?;
            }
        }

        if plan.replayed_group_clocks {
            store
                .sync_oplog()
                .set_sync_watermark(GROUP_CLOCK_REPLAY_PENDING_KEY, 0)?;
        }

        Ok(SyncRunReport {
            pushed_events: plan.pushed_events,
            pulled_events,
            pushed_blobs: plan.pushed_blobs,
            pulled_blobs: plan.pulled_blobs,
        })
    }
}

enum StageAttemptOutcome {
    Done(SyncNetworkPhaseResult),
    RetryAfterInvalidate,
}

fn ensure_all_dirs(transport: &dyn SyncTransport) -> Result<(), SyncError> {
    transport.ensure_dir("")?;
    transport.ensure_dir("batches")?;
    transport.ensure_dir("blobs")?;
    transport.ensure_dir("nodes")?;
    Ok(())
}

fn put_with_dir_fallback(
    transport: &dyn SyncTransport,
    rel_path: &str,
    bytes: &[u8],
    dirs_ensured: &mut bool,
) -> Result<(), SyncError> {
    if *dirs_ensured {
        if transport.put_bytes_direct(rel_path, bytes)? {
            return Ok(());
        }
        ensure_all_dirs(transport)?;
        *dirs_ensured = true;
    }
    transport.put_bytes(rel_path, bytes)
}

fn cached_local_manifest(cache: &SyncRuntimeCache, local_node_id: &str) -> Option<NodeManifest> {
    if !cache.persisted.local_manifest_loaded
        || cache.persisted.local_node_id.as_deref() != Some(local_node_id)
    {
        return None;
    }
    Some(NodeManifest {
        node_id: local_node_id.to_owned(),
        device_name: cache.persisted.local_device_name.clone(),
        latest_seq: cache.persisted.local_latest_seq,
        batches: cache
            .persisted
            .local_batches
            .iter()
            .map(|b| NodeBatchDescriptor {
                prev_seq: b.prev_seq,
                max_seq: b.max_seq,
                rel_path: b.rel_path.clone(),
            })
            .collect(),
    })
}

fn store_local_manifest_in_cache(cache: &mut SyncRuntimeCache, manifest: &NodeManifest) {
    cache.persisted.local_node_id = Some(manifest.node_id.clone());
    cache.persisted.local_device_name = manifest.device_name.clone();
    cache.persisted.local_latest_seq = manifest.latest_seq;
    cache.persisted.local_manifest_loaded = true;
    cache.persisted.local_batches = manifest
        .batches
        .iter()
        .map(|b| CachedNodeBatchDescriptor {
            prev_seq: b.prev_seq,
            max_seq: b.max_seq,
            rel_path: b.rel_path.clone(),
        })
        .collect();
}

struct NetworkAttemptCtx<'a> {
    snapshot: &'a LocalSyncSnapshot,
    transport: &'a dyn SyncTransport,
    passphrase: &'a [u8],
    now_ms: i64,
    direction: SyncDirection,
    using_cached_session: bool,
}

struct PushStageOutcome {
    pushed_events: usize,
    pushed_blobs: usize,
    pushed_watermark_seq: Option<i64>,
    need_root_manifest_reconcile: bool,
    needs_full_rescan: bool,
}

struct PeerDiscoveryOutcome {
    known_nodes: BTreeSet<String>,
    remote_meta_by_node: BTreeMap<String, CachedNodeFingerprint>,
}

fn execute_network_stage_attempt(
    ctx: &NetworkAttemptCtx<'_>,
    cache: &mut SyncRuntimeCache,
) -> Result<StageAttemptOutcome, SyncError> {
    let Some((master_key, repo_epoch)) = resolve_session_key_and_epoch(ctx, cache)? else {
        return Ok(StageAttemptOutcome::RetryAfterInvalidate);
    };

    let repo_changed =
        ctx.snapshot.stored_repo_epoch != 0 && ctx.snapshot.stored_repo_epoch != repo_epoch;
    if !ctx.snapshot.reset_watermarks && repo_changed {
        return Ok(StageAttemptOutcome::Done(
            SyncNetworkPhaseResult::NeedsFullRescan,
        ));
    }

    if is_fast_push_only_noop(ctx, cache) {
        return Ok(StageAttemptOutcome::Done(
            SyncNetworkPhaseResult::ReadyToCommit(SyncCommitPlan {
                repo_epoch,
                repo_reset: false,
                replayed_group_clocks: false,
                pushed_watermark_seq: None,
                pulled_batches: Vec::new(),
                pushed_events: 0,
                pushed_blobs: 0,
                pulled_blobs: 0,
            }),
        ));
    }

    let push_out = execute_push_stage(ctx, &master_key, cache)?;
    if push_out.needs_full_rescan {
        return Ok(StageAttemptOutcome::Done(
            SyncNetworkPhaseResult::NeedsFullRescan,
        ));
    }

    if ctx.direction == SyncDirection::PushOnly {
        reconcile_root_manifest_for_push_only(
            ctx,
            &master_key,
            cache,
            push_out.need_root_manifest_reconcile,
        )?;
        return Ok(StageAttemptOutcome::Done(
            SyncNetworkPhaseResult::ReadyToCommit(SyncCommitPlan {
                repo_epoch,
                repo_reset: repo_changed || ctx.snapshot.reset_watermarks,
                replayed_group_clocks: false,
                pushed_watermark_seq: push_out.pushed_watermark_seq,
                pulled_batches: Vec::new(),
                pushed_events: push_out.pushed_events,
                pushed_blobs: push_out.pushed_blobs,
                pulled_blobs: 0,
            }),
        ));
    }

    let Some(discovery) = discover_remote_peer_nodes(
        ctx,
        &master_key,
        cache,
        push_out.need_root_manifest_reconcile || ctx.snapshot.replay_group_clocks,
    )?
    else {
        return Ok(StageAttemptOutcome::RetryAfterInvalidate);
    };

    let (pulled_batches, pulled_blobs) = execute_pull_stage(
        ctx,
        &master_key,
        cache,
        &discovery,
        repo_changed || ctx.snapshot.reset_watermarks,
    )?;

    Ok(StageAttemptOutcome::Done(
        SyncNetworkPhaseResult::ReadyToCommit(SyncCommitPlan {
            repo_epoch,
            repo_reset: repo_changed || ctx.snapshot.reset_watermarks,
            replayed_group_clocks: ctx.snapshot.replay_group_clocks,
            pushed_watermark_seq: push_out.pushed_watermark_seq,
            pulled_batches,
            pushed_events: push_out.pushed_events,
            pushed_blobs: push_out.pushed_blobs,
            pulled_blobs,
        }),
    ))
}

/// Resolves the verified E2EE master key and repository epoch, reusing cached key
/// material when valid or bootstrapping/verifying `repo_meta.json` + `key_check.cxs`.
fn resolve_session_key_and_epoch(
    ctx: &NetworkAttemptCtx<'_>,
    cache: &mut SyncRuntimeCache,
) -> Result<Option<(E2eeMasterKey, i64)>, SyncError> {
    if ctx.using_cached_session {
        return Ok(cache
            .matching_verified_key(ctx.passphrase)
            .map(|(key, _salt, epoch)| (key.clone(), epoch)));
    }
    ensure_all_dirs(ctx.transport)?;
    cache.persisted.dirs_ensured = true;
    let (key, salt_hex) = bootstrap_or_verify_repository(ctx.transport, ctx.passphrase)?;
    let epoch = compute_repo_epoch(&salt_hex);
    cache.record_verified_key(ctx.passphrase, salt_hex, epoch, key.clone());
    Ok(Some((key, epoch)))
}

fn is_fast_push_only_noop(ctx: &NetworkAttemptCtx<'_>, cache: &SyncRuntimeCache) -> bool {
    let device_name_needs_update = ctx.snapshot.device_name.is_some()
        && cache.persisted.local_device_name != ctx.snapshot.device_name;
    ctx.direction == SyncDirection::PushOnly
        && ctx.using_cached_session
        && ctx.snapshot.pending_batches.is_empty()
        && ctx.snapshot.trailing_empty_max_seq.is_none()
        && cache.persisted.local_manifest_loaded
        && cache.persisted.local_node_id.as_deref() == Some(ctx.snapshot.local_node_id.as_str())
        && !device_name_needs_update
}

/// Pushes staged local batches and deduplicated CAS blobs and updates the local node manifest.
fn execute_push_stage(
    ctx: &NetworkAttemptCtx<'_>,
    master_key: &E2eeMasterKey,
    cache: &mut SyncRuntimeCache,
) -> Result<PushStageOutcome, SyncError> {
    let local_node_id = &ctx.snapshot.local_node_id;
    let mut pushed_events = 0usize;
    let mut pushed_blobs = 0usize;
    let mut pushed_watermark_seq = ctx.snapshot.reset_watermarks.then_some(0);
    let need_root_manifest_reconcile = !cache.persisted.root_manifest_synced
        || !cache.persisted.known_nodes.contains(local_node_id);

    let run_push = ctx.direction != SyncDirection::PullOnly || !ctx.using_cached_session;
    if !run_push {
        return Ok(PushStageOutcome {
            pushed_events,
            pushed_blobs,
            pushed_watermark_seq,
            need_root_manifest_reconcile,
            needs_full_rescan: false,
        });
    }

    let (mut local_manifest, remote_local_existed) = if ctx.using_cached_session
        && let Some(cached) = cached_local_manifest(cache, local_node_id)
        && ctx
            .transport
            .exists(&format!("nodes/{local_node_id}.cxs"))?
    {
        (cached, true)
    } else {
        let loaded = load_node_manifest(ctx.transport, master_key, local_node_id)?;
        let existed = loaded.is_some();
        let manifest = loaded.unwrap_or_else(|| NodeManifest {
            node_id: local_node_id.clone(),
            device_name: ctx.snapshot.device_name.clone(),
            latest_seq: 0,
            batches: Vec::new(),
        });
        let remote_local_empty = manifest.batches.is_empty() && manifest.latest_seq == 0;
        if !ctx.snapshot.reset_watermarks && remote_local_empty && ctx.snapshot.local_pushed_seq > 0
        {
            return Ok(PushStageOutcome {
                pushed_events: 0,
                pushed_blobs: 0,
                pushed_watermark_seq: None,
                need_root_manifest_reconcile,
                needs_full_rescan: true,
            });
        }
        store_local_manifest_in_cache(cache, &manifest);
        (manifest, existed)
    };

    let mut uploaded_blobs_this_run = BTreeSet::new();
    let mut wrote_local_node_manifest = false;
    let mut node_manifest_dirty = false;
    if ctx.snapshot.device_name.is_some() && local_manifest.device_name != ctx.snapshot.device_name
    {
        local_manifest
            .device_name
            .clone_from(&ctx.snapshot.device_name);
        node_manifest_dirty = true;
    }

    for batch in &ctx.snapshot.pending_batches {
        pushed_blobs += upload_missing_batch_blobs(
            ctx,
            master_key,
            &batch.events,
            &mut uploaded_blobs_this_run,
            &mut cache.persisted.dirs_ensured,
        )?;

        let event_count = batch.events.len();
        let batch_rel = format!("batches/{local_node_id}-{}.cxs", batch.max_seq);
        let batch_aad = format!("batch:{local_node_id}:{}", batch.max_seq);
        let batch_payload = EncryptedBatchPayload {
            node_id: local_node_id.clone(),
            prev_seq: batch.prev_seq,
            max_seq: batch.max_seq,
            created_at_ms: ctx.now_ms,
            events: batch.events.clone(),
        };
        let batch_json = zeroize::Zeroizing::new(
            serde_json::to_vec(&batch_payload)
                .map_err(|err| SyncError::Crypto(format!("serialize sync batch: {err}")))?,
        );
        let sealed_batch = seal_e2ee_payload(master_key, batch_aad.as_bytes(), &batch_json)?;
        put_with_dir_fallback(
            ctx.transport,
            &batch_rel,
            &sealed_batch,
            &mut cache.persisted.dirs_ensured,
        )?;

        local_manifest.node_id.clone_from(local_node_id);
        local_manifest.latest_seq = batch.max_seq;
        local_manifest
            .batches
            .retain(|b| b.max_seq != batch.max_seq);
        local_manifest.batches.push(NodeBatchDescriptor {
            prev_seq: batch.prev_seq,
            max_seq: batch.max_seq,
            rel_path: batch_rel,
        });
        local_manifest.batches.sort_by_key(|b| b.max_seq);
        let _compacted = compact_local_batches_if_needed(
            ctx.transport,
            master_key,
            local_node_id,
            &mut local_manifest,
            ctx.now_ms,
        )?;
        save_node_manifest_cached(
            ctx.transport,
            master_key,
            &local_manifest,
            &mut cache.persisted.dirs_ensured,
        )?;
        store_local_manifest_in_cache(cache, &local_manifest);
        wrote_local_node_manifest = true;
        node_manifest_dirty = false;

        pushed_watermark_seq = Some(batch.max_seq);
        pushed_events += event_count;
    }

    if let Some(empty_max) = ctx.snapshot.trailing_empty_max_seq {
        pushed_watermark_seq =
            Some(pushed_watermark_seq.map_or(empty_max, |prev| prev.max(empty_max)));
    }

    if (!remote_local_existed && !wrote_local_node_manifest && local_manifest.batches.is_empty())
        || node_manifest_dirty
    {
        save_node_manifest_cached(
            ctx.transport,
            master_key,
            &local_manifest,
            &mut cache.persisted.dirs_ensured,
        )?;
        store_local_manifest_in_cache(cache, &local_manifest);
    }

    Ok(PushStageOutcome {
        pushed_events,
        pushed_blobs,
        pushed_watermark_seq,
        need_root_manifest_reconcile,
        needs_full_rescan: false,
    })
}

fn upload_missing_batch_blobs(
    ctx: &NetworkAttemptCtx<'_>,
    master_key: &E2eeMasterKey,
    events: &[SyncBatchEvent],
    uploaded_blobs_this_run: &mut BTreeSet<String>,
    dirs_ensured: &mut bool,
) -> Result<usize, SyncError> {
    let mut uploaded = 0usize;
    for blob_hash in collect_sync_batch_blob_hashes(events) {
        if !is_valid_sha256_hex(&blob_hash) || uploaded_blobs_this_run.contains(&blob_hash) {
            continue;
        }
        let blob_rel = format!("blobs/{blob_hash}.cxb");
        if !ctx.transport.exists(&blob_rel)? {
            let plain_blob = ctx.snapshot.blobs.get_bytes(&blob_hash)?;
            let blob_aad = format!("blob:{blob_hash}");
            let sealed_blob = seal_e2ee_payload(master_key, blob_aad.as_bytes(), &plain_blob)?;
            put_with_dir_fallback(ctx.transport, &blob_rel, &sealed_blob, dirs_ensured)?;
            uploaded += 1;
        }
        uploaded_blobs_this_run.insert(blob_hash);
    }
    Ok(uploaded)
}

fn reconcile_root_manifest_for_push_only(
    ctx: &NetworkAttemptCtx<'_>,
    master_key: &E2eeMasterKey,
    cache: &mut SyncRuntimeCache,
    need_reconcile: bool,
) -> Result<(), SyncError> {
    if !need_reconcile {
        return Ok(());
    }
    let local_node_id = &ctx.snapshot.local_node_id;
    let (mut known, remote_manifest_nodes) =
        discover_known_nodes_from_root_manifest(ctx.transport, master_key)?;
    known.extend(cache.persisted.known_nodes.iter().cloned());
    known.insert(local_node_id.clone());
    if remote_manifest_nodes.as_ref() != Some(&known) {
        save_root_manifest_cached(
            ctx.transport,
            master_key,
            &known,
            &mut cache.persisted.dirs_ensured,
        )?;
    }
    cache.persisted.known_nodes = known;
    cache.persisted.root_manifest_synced = true;
    Ok(())
}

/// Discovers remote peer node manifests via 1-RTT `PROPFIND Depth: 1 nodes/`, detecting
/// silent remote wipes and keeping `manifest.cxs` reconciled without redundant GETs.
fn discover_remote_peer_nodes(
    ctx: &NetworkAttemptCtx<'_>,
    master_key: &E2eeMasterKey,
    cache: &mut SyncRuntimeCache,
    mut need_root_manifest_reconcile: bool,
) -> Result<Option<PeerDiscoveryOutcome>, SyncError> {
    let local_node_id = &ctx.snapshot.local_node_id;
    let propfind_entries = ctx.transport.list_dir_entries("nodes")?;
    let mut remote_meta_by_node: BTreeMap<String, CachedNodeFingerprint> = BTreeMap::new();
    let mut propfind_nodes: BTreeSet<String> = BTreeSet::new();
    for entry in propfind_entries {
        if let Some(stem) = entry.name.strip_suffix(".cxs")
            && is_safe_node_id(stem)
        {
            propfind_nodes.insert(stem.to_owned());
            remote_meta_by_node.insert(
                stem.to_owned(),
                CachedNodeFingerprint {
                    etag: entry.etag,
                    last_modified: entry.last_modified,
                    content_length: entry.content_length,
                },
            );
        }
    }

    if ctx.using_cached_session && propfind_nodes.is_empty() && cache.persisted.root_manifest_synced
    {
        let (_, root_opt) = discover_known_nodes_from_root_manifest(ctx.transport, master_key)?;
        if root_opt.is_none() {
            return Ok(None);
        }
    }

    let mut known_nodes: BTreeSet<String> =
        if ctx.using_cached_session && !propfind_nodes.is_empty() {
            let mut set = propfind_nodes.clone();
            set.insert(local_node_id.clone());
            set
        } else {
            let (mut from_root, remote_manifest_nodes) =
                discover_known_nodes_from_root_manifest(ctx.transport, master_key)?;
            from_root.extend(propfind_nodes.iter().cloned());
            from_root.insert(local_node_id.clone());
            if remote_manifest_nodes.as_ref() != Some(&from_root) {
                save_root_manifest_cached(
                    ctx.transport,
                    master_key,
                    &from_root,
                    &mut cache.persisted.dirs_ensured,
                )?;
            }
            cache.persisted.root_manifest_synced = true;
            need_root_manifest_reconcile = false;
            from_root
        };

    if need_root_manifest_reconcile && !ctx.using_cached_session {
        let (mut from_root, remote_manifest_nodes) =
            discover_known_nodes_from_root_manifest(ctx.transport, master_key)?;
        from_root.extend(known_nodes.iter().cloned());
        from_root.insert(local_node_id.clone());
        if remote_manifest_nodes.as_ref() != Some(&from_root) {
            save_root_manifest_cached(
                ctx.transport,
                master_key,
                &from_root,
                &mut cache.persisted.dirs_ensured,
            )?;
        }
        known_nodes = from_root;
        cache.persisted.root_manifest_synced = true;
    } else if !propfind_nodes.is_empty() && !propfind_nodes.is_subset(&cache.persisted.known_nodes)
    {
        cache
            .persisted
            .known_nodes
            .extend(known_nodes.iter().cloned());
    } else {
        cache.persisted.known_nodes.insert(local_node_id.clone());
    }

    Ok(Some(PeerDiscoveryOutcome {
        known_nodes,
        remote_meta_by_node,
    }))
}

/// Pulls only modified peer node manifests, decrypts incremental batches, verifies
/// SHA-256 content hashes for missing CAS blobs, and updates cached peer fingerprints.
fn execute_pull_stage(
    ctx: &NetworkAttemptCtx<'_>,
    master_key: &E2eeMasterKey,
    cache: &mut SyncRuntimeCache,
    discovery: &PeerDiscoveryOutcome,
    force_full_pull: bool,
) -> Result<(Vec<PulledPeerBatch>, usize), SyncError> {
    let local_node_id = &ctx.snapshot.local_node_id;
    let mut pulled_batches = Vec::new();
    let mut pulled_blobs = 0usize;

    for peer_node_id in &discovery.known_nodes {
        if peer_node_id == local_node_id || !is_safe_node_id(peer_node_id) {
            continue;
        }
        let done_seq = if force_full_pull {
            0
        } else {
            ctx.snapshot
                .peer_watermarks
                .get(peer_node_id)
                .copied()
                .unwrap_or(0)
        };

        let replay_groups_only = ctx.snapshot.replay_group_clocks;
        let remote_fp = discovery.remote_meta_by_node.get(peer_node_id);
        let cached_fp = cache.persisted.node_fingerprints.get(peer_node_id);
        if ctx.using_cached_session
            && !force_full_pull
            && !replay_groups_only
            && let (Some(rem), Some(prev)) = (remote_fp, cached_fp)
            && rem.matches(prev)
        {
            continue;
        }

        let if_none_match = if ctx.using_cached_session && !force_full_pull && !replay_groups_only {
            cached_fp.and_then(|fp| fp.etag.as_deref())
        } else {
            None
        };

        let rel = format!("nodes/{peer_node_id}.cxs");
        let (sealed_manifest, fetched_fp) =
            match ctx.transport.get_conditional(&rel, if_none_match)? {
                ConditionalGetResult::NotModified => {
                    if let Some(rem) = remote_fp
                        && rem.has_any_signal()
                    {
                        cache
                            .persisted
                            .node_fingerprints
                            .insert(peer_node_id.clone(), rem.clone());
                    }
                    continue;
                }
                ConditionalGetResult::NotFound => {
                    cache.persisted.node_fingerprints.remove(peer_node_id);
                    continue;
                }
                ConditionalGetResult::Found {
                    bytes,
                    etag,
                    last_modified,
                    content_length,
                } => {
                    let merged_fp = CachedNodeFingerprint {
                        etag: etag.or_else(|| remote_fp.and_then(|r| r.etag.clone())),
                        last_modified: last_modified
                            .or_else(|| remote_fp.and_then(|r| r.last_modified.clone())),
                        content_length: content_length
                            .or_else(|| remote_fp.and_then(|r| r.content_length)),
                    };
                    (bytes, merged_fp)
                }
            };

        let aad = format!("node:{peer_node_id}");
        let plain = open_e2ee_payload(master_key, aad.as_bytes(), &sealed_manifest)?;
        let mut peer_manifest: NodeManifest = serde_json::from_slice(&plain)
            .map_err(|err| SyncError::Crypto(format!("corrupt node manifest {rel}: {err}")))?;
        peer_manifest.batches.sort_by_key(|b| b.max_seq);

        for desc in peer_manifest.batches {
            let already_consumed = desc.max_seq <= done_seq;
            if already_consumed && !replay_groups_only {
                continue;
            }
            let raw_batch = ctx.transport.get_optional(&desc.rel_path)?.ok_or_else(|| {
                SyncError::Transport(format!(
                    "referenced peer sync batch missing at {}",
                    desc.rel_path
                ))
            })?;
            let expected_aad = format!("batch:{peer_node_id}:{}", desc.max_seq);
            let batch_plain = zeroize::Zeroizing::new(open_e2ee_payload(
                master_key,
                expected_aad.as_bytes(),
                &raw_batch,
            )?);
            let mut batch: EncryptedBatchPayload =
                serde_json::from_slice(&batch_plain).map_err(|err| {
                    SyncError::Crypto(format!("corrupt decrypted sync batch JSON: {err}"))
                })?;

            if batch.node_id != *peer_node_id || batch.max_seq != desc.max_seq {
                return Err(SyncError::AuthenticationFailed(
                    "decrypted sync batch metadata does not match envelope identity".to_owned(),
                ));
            }

            if already_consumed {
                // Upgrade self-heal: replay only lightweight group HLC operations from already
                // consumed batches without re-downloading blobs or resurrecting deleted clips.
                batch.events.retain(|ev| ev.group_op.is_some());
                if batch.events.is_empty() {
                    continue;
                }
            } else {
                pulled_blobs += fetch_missing_peer_blobs(ctx, master_key, &batch.events)?;
            }
            batch.events.sort_by(|a, b| a.hlc_clock.cmp(&b.hlc_clock));
            pulled_batches.push(PulledPeerBatch {
                peer_node_id: peer_node_id.clone(),
                max_seq: desc.max_seq,
                events: batch.events,
            });
        }

        if fetched_fp.has_any_signal() {
            cache
                .persisted
                .node_fingerprints
                .insert(peer_node_id.clone(), fetched_fp);
        }
    }

    Ok((pulled_batches, pulled_blobs))
}

fn fetch_missing_peer_blobs(
    ctx: &NetworkAttemptCtx<'_>,
    master_key: &E2eeMasterKey,
    events: &[SyncBatchEvent],
) -> Result<usize, SyncError> {
    let mut fetched = 0usize;
    for blob_hash in collect_sync_batch_blob_hashes(events) {
        if !is_valid_sha256_hex(&blob_hash) {
            return Err(SyncError::Crypto(format!(
                "malformed remote blob SHA-256 hash {blob_hash:?}"
            )));
        }
        if ctx.snapshot.blobs.exists(&blob_hash) {
            continue;
        }
        let blob_rel = format!("blobs/{blob_hash}.cxb");
        let sealed_blob = ctx
            .transport
            .get_optional(&blob_rel)?
            .ok_or_else(|| SyncError::Transport(format!("missing remote CAS blob {blob_rel}")))?;
        let blob_aad = format!("blob:{blob_hash}");
        let plain_blob = zeroize::Zeroizing::new(open_e2ee_payload(
            master_key,
            blob_aad.as_bytes(),
            &sealed_blob,
        )?);
        let actual_hash = sha256_hex(&plain_blob);
        if actual_hash != blob_hash {
            return Err(SyncError::AuthenticationFailed(format!(
                "decrypted blob digest mismatch: expected {blob_hash}, got {actual_hash}"
            )));
        }
        ctx.snapshot.blobs.put_bytes(&plain_blob)?;
        fetched += 1;
    }
    Ok(fetched)
}

fn bootstrap_or_verify_repository(
    transport: &dyn SyncTransport,
    passphrase: &[u8],
) -> Result<(E2eeMasterKey, String), SyncError> {
    if let Some(meta_bytes) = transport.get_optional(REPO_META_PATH)? {
        return verify_existing_repository_meta(transport, passphrase, &meta_bytes);
    }

    let salt = generate_repo_salt();
    let salt_hex = hex::encode(salt);
    let master_key = E2eeMasterKey::derive(passphrase, &salt)?;
    let meta = RepoMeta {
        protocol_version: REPO_PROTOCOL_VERSION,
        repo_salt_hex: salt_hex.clone(),
    };
    let meta_json = serde_json::to_vec_pretty(&meta)
        .map_err(|err| SyncError::Crypto(format!("serialize repo_meta.json: {err}")))?;

    // Claim `repo_meta.json` atomically (`If-None-Match: *`) before writing `key_check.cxs`
    // so two devices initializing an empty repository simultaneously converge on the winner's salt.
    if transport.put_bytes_if_absent(REPO_META_PATH, &meta_json)? {
        write_key_check(transport, &master_key)?;
        return Ok((master_key, salt_hex));
    }

    let winner_meta = transport.get_optional(REPO_META_PATH)?.ok_or_else(|| {
        SyncError::Transport(
            "repo_meta.json disappeared after conditional bootstrap conflict".to_owned(),
        )
    })?;
    verify_existing_repository_meta(transport, passphrase, &winner_meta)
}

fn verify_existing_repository_meta(
    transport: &dyn SyncTransport,
    passphrase: &[u8],
    meta_bytes: &[u8],
) -> Result<(E2eeMasterKey, String), SyncError> {
    let meta: RepoMeta = serde_json::from_slice(meta_bytes).map_err(|err| {
        SyncError::InvalidConfig(format!("malformed remote repo_meta.json: {err}"))
    })?;
    if meta.protocol_version != REPO_PROTOCOL_VERSION {
        return Err(SyncError::InvalidConfig(format!(
            "unsupported remote sync repository version {}",
            meta.protocol_version
        )));
    }
    let salt_vec = hex::decode(meta.repo_salt_hex.trim()).map_err(|err| {
        SyncError::InvalidConfig(format!("invalid repo_salt_hex in repo_meta.json: {err}"))
    })?;
    if salt_vec.len() != E2EE_REPO_SALT_LEN {
        return Err(SyncError::InvalidConfig(
            "repo_salt_hex must decode to 16 bytes".to_owned(),
        ));
    }
    let mut salt = [0u8; E2EE_REPO_SALT_LEN];
    salt.copy_from_slice(&salt_vec);

    let master_key = E2eeMasterKey::derive_legacy(passphrase, &salt)?;
    if let Some(check_bytes) = transport.get_optional(KEY_CHECK_PATH)? {
        verify_key_check_bytes(&master_key, &check_bytes)?;
    } else {
        // `repo_meta.json` exists but `key_check.cxs` is missing (e.g. crash between the two
        // bootstrap writes, or the server lost the file). Never bind the verifier to an
        // unverified passphrase: first prove knowledge of the key by opening an existing
        // encrypted repository object, then publish the verifier create-if-absent so two
        // devices racing to repair it converge on the first valid writer.
        verify_key_against_existing_repository_objects(transport, &master_key)?;
        let sealed = seal_key_check(&master_key)?;
        if !transport.put_bytes_if_absent(KEY_CHECK_PATH, &sealed)? {
            let winner = transport.get_optional(KEY_CHECK_PATH)?.ok_or_else(|| {
                SyncError::Transport(
                    "key_check.cxs disappeared after conditional repair conflict".to_owned(),
                )
            })?;
            verify_key_check_bytes(&master_key, &winner)?;
        }
    }

    Ok((master_key, hex::encode(salt)))
}

fn verify_key_check_bytes(master_key: &E2eeMasterKey, check_bytes: &[u8]) -> Result<(), SyncError> {
    let plain = open_e2ee_payload(master_key, AAD_KEY_CHECK, check_bytes).map_err(|_| {
        SyncError::InvalidPassphrase(
            "E2EE passphrase does not match remote repository key_check.cxs".to_owned(),
        )
    })?;
    let parsed: KeyCheckPayload = serde_json::from_slice(&plain)
        .map_err(|_| SyncError::InvalidPassphrase("corrupt key_check.cxs payload".to_owned()))?;
    if parsed.magic != KEY_CHECK_MAGIC {
        return Err(SyncError::InvalidPassphrase(
            "unexpected key_check.cxs verifier magic".to_owned(),
        ));
    }
    Ok(())
}

/// Proves `master_key` matches an existing repository by authenticating at least one encrypted
/// object that already exists remotely (root manifest, a node manifest, or a batch). If no such
/// object exists, there is nothing to prove knowledge against and repair is refused.
fn verify_key_against_existing_repository_objects(
    transport: &dyn SyncTransport,
    master_key: &E2eeMasterKey,
) -> Result<(), SyncError> {
    if let Some(sealed_root) = transport.get_optional(ROOT_MANIFEST_PATH)? {
        return open_e2ee_payload(master_key, AAD_ROOT_MANIFEST, &sealed_root)
            .map(|_| ())
            .map_err(|_| {
                SyncError::InvalidPassphrase(
                    "E2EE passphrase does not match the existing remote repository (manifest.cxs)"
                        .to_owned(),
                )
            });
    }
    if let Ok(node_files) = transport.list_dir_files("nodes") {
        for file in node_files.into_iter().take(8) {
            let Some(node_id) = file.strip_suffix(".cxs") else {
                continue;
            };
            let rel = format!("nodes/{node_id}.cxs");
            if let Some(sealed) = transport.get_optional(&rel)? {
                let aad = format!("node:{node_id}");
                return open_e2ee_payload(master_key, aad.as_bytes(), &sealed)
                    .map(|_| ())
                    .map_err(|_| {
                        SyncError::InvalidPassphrase(
                            "E2EE passphrase does not match the existing remote repository (node manifest)"
                                .to_owned(),
                        )
                    });
            }
        }
    }
    Err(SyncError::InvalidPassphrase(
        "cannot verify E2EE passphrase: key_check.cxs is missing and no existing encrypted repository object is available to authenticate against"
            .to_owned(),
    ))
}

fn seal_key_check(master_key: &E2eeMasterKey) -> Result<Vec<u8>, SyncError> {
    let verifier = KeyCheckPayload {
        magic: KEY_CHECK_MAGIC.to_owned(),
    };
    let plain = serde_json::to_vec(&verifier)
        .map_err(|err| SyncError::Crypto(format!("serialize key_check: {err}")))?;
    seal_e2ee_payload(master_key, AAD_KEY_CHECK, &plain)
}

fn write_key_check(
    transport: &dyn SyncTransport,
    master_key: &E2eeMasterKey,
) -> Result<(), SyncError> {
    let sealed = seal_key_check(master_key)?;
    transport.put_bytes(KEY_CHECK_PATH, &sealed)
}

/// Derives a deterministic non-zero integer fingerprint from `repo_salt_hex` so switching to a
/// wiped or brand-new remote repository cleanly resets stale watermarks.
fn compute_repo_epoch(repo_salt_hex: &str) -> i64 {
    i64::from_str_radix(&repo_salt_hex[..12.min(repo_salt_hex.len())], 16)
        .unwrap_or(1)
        .max(1)
}

fn discover_known_nodes_from_root_manifest(
    transport: &dyn SyncTransport,
    master_key: &E2eeMasterKey,
) -> Result<(BTreeSet<String>, Option<BTreeSet<String>>), SyncError> {
    let mut nodes = BTreeSet::new();
    let mut manifest_nodes = None;

    if let Some(sealed_root) = transport.get_optional(ROOT_MANIFEST_PATH)? {
        let plain = open_e2ee_payload(master_key, AAD_ROOT_MANIFEST, &sealed_root)?;
        let root: RootManifest = serde_json::from_slice(&plain)
            .map_err(|err| SyncError::Crypto(format!("corrupt manifest.cxs: {err}")))?;
        let mut from_manifest = BTreeSet::new();
        for n in root.nodes {
            if is_safe_node_id(&n) {
                nodes.insert(n.clone());
                from_manifest.insert(n);
            }
        }
        manifest_nodes = Some(from_manifest);
    }

    Ok((nodes, manifest_nodes))
}

/// Compacts the oldest `COMPACT_OLDEST_BATCH_COUNT` entries of `local_manifest.batches` into a
/// single deduplicated batch file whenever the batch list exceeds `MAX_UNCOMPACTED_NODE_BATCHES`,
/// keeping node manifest size bounded while preserving idempotent `max_seq` watermarks for peers.
fn compact_local_batches_if_needed(
    transport: &dyn SyncTransport,
    master_key: &E2eeMasterKey,
    local_node_id: &str,
    local_manifest: &mut NodeManifest,
    now_ms: i64,
) -> Result<bool, SyncError> {
    if local_manifest.batches.len() <= MAX_UNCOMPACTED_NODE_BATCHES {
        return Ok(false);
    }

    let merge_count = COMPACT_OLDEST_BATCH_COUNT.min(local_manifest.batches.len());
    if merge_count < 2 {
        return Ok(false);
    }

    let prefix = &local_manifest.batches[..merge_count];
    let first_prev = prefix[0].prev_seq;
    let last_max = prefix[merge_count - 1].max_seq;

    let mut latest_clip_by_uuid: std::collections::BTreeMap<String, SyncBatchEvent> =
        std::collections::BTreeMap::new();
    let mut group_ops: Vec<SyncBatchEvent> = Vec::new();
    let mut seen_group_uuids: BTreeSet<String> = BTreeSet::new();

    for desc in prefix {
        let Some(raw) = transport.get_optional(&desc.rel_path)? else {
            return Ok(false);
        };
        let aad = format!("batch:{local_node_id}:{}", desc.max_seq);
        let plain = zeroize::Zeroizing::new(open_e2ee_payload(master_key, aad.as_bytes(), &raw)?);
        let batch: EncryptedBatchPayload = serde_json::from_slice(&plain).map_err(|err| {
            SyncError::Crypto(format!("corrupt local sync batch during compaction: {err}"))
        })?;
        for ev in batch.events {
            if ev.group_op.is_some() {
                if seen_group_uuids.insert(ev.sync_uuid.clone()) {
                    group_ops.push(ev);
                }
            } else {
                match latest_clip_by_uuid.get(&ev.sync_uuid) {
                    Some(existing) if existing.hlc_clock >= ev.hlc_clock => {}
                    _ => {
                        latest_clip_by_uuid.insert(ev.sync_uuid.clone(), ev);
                    }
                }
            }
        }
        if latest_clip_by_uuid.len().saturating_add(group_ops.len()) > MAX_COMPACTED_BATCH_EVENTS {
            return Ok(false);
        }
    }

    let mut merged_events: Vec<SyncBatchEvent> =
        latest_clip_by_uuid.into_values().chain(group_ops).collect();
    merged_events.sort_by(|a, b| a.hlc_clock.cmp(&b.hlc_clock));

    let compacted_rel = format!("batches/{local_node_id}-{last_max}.cxs");
    let compacted_aad = format!("batch:{local_node_id}:{last_max}");
    let compacted_payload = EncryptedBatchPayload {
        node_id: local_node_id.to_owned(),
        prev_seq: first_prev,
        max_seq: last_max,
        created_at_ms: now_ms,
        events: merged_events,
    };
    let compacted_json = zeroize::Zeroizing::new(
        serde_json::to_vec(&compacted_payload)
            .map_err(|err| SyncError::Crypto(format!("serialize compacted sync batch: {err}")))?,
    );
    let sealed = seal_e2ee_payload(master_key, compacted_aad.as_bytes(), &compacted_json)?;
    transport.put_bytes(&compacted_rel, &sealed)?;

    local_manifest.batches.drain(..merge_count);
    local_manifest.batches.insert(
        0,
        NodeBatchDescriptor {
            prev_seq: first_prev,
            max_seq: last_max,
            rel_path: compacted_rel,
        },
    );
    Ok(true)
}

fn save_root_manifest_cached(
    transport: &dyn SyncTransport,
    master_key: &E2eeMasterKey,
    nodes: &BTreeSet<String>,
    dirs_ensured: &mut bool,
) -> Result<(), SyncError> {
    let root = RootManifest {
        nodes: nodes.clone(),
    };
    let plain = serde_json::to_vec(&root)
        .map_err(|err| SyncError::Crypto(format!("serialize manifest.cxs: {err}")))?;
    let sealed = seal_e2ee_payload(master_key, AAD_ROOT_MANIFEST, &plain)?;
    put_with_dir_fallback(transport, ROOT_MANIFEST_PATH, &sealed, dirs_ensured)
}

fn load_node_manifest(
    transport: &dyn SyncTransport,
    master_key: &E2eeMasterKey,
    node_id: &str,
) -> Result<Option<NodeManifest>, SyncError> {
    let rel = format!("nodes/{node_id}.cxs");
    let Some(sealed) = transport.get_optional(&rel)? else {
        return Ok(None);
    };
    let aad = format!("node:{node_id}");
    let plain = open_e2ee_payload(master_key, aad.as_bytes(), &sealed)?;
    let manifest: NodeManifest = serde_json::from_slice(&plain)
        .map_err(|err| SyncError::Crypto(format!("corrupt node manifest {rel}: {err}")))?;
    Ok(Some(manifest))
}

fn save_node_manifest_cached(
    transport: &dyn SyncTransport,
    master_key: &E2eeMasterKey,
    manifest: &NodeManifest,
    dirs_ensured: &mut bool,
) -> Result<(), SyncError> {
    let rel = format!("nodes/{}.cxs", manifest.node_id);
    let aad = format!("node:{}", manifest.node_id);
    let plain = serde_json::to_vec(manifest)
        .map_err(|err| SyncError::Crypto(format!("serialize node manifest {rel}: {err}")))?;
    let sealed = seal_e2ee_payload(master_key, aad.as_bytes(), &plain)?;
    put_with_dir_fallback(transport, &rel, &sealed, dirs_ensured)
}

fn is_safe_node_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn is_valid_sha256_hex(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}
