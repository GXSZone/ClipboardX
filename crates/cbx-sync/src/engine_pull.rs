//! Discovers and stages the next confirmed prefix of each remote peer's changes.

use std::collections::BTreeMap;

use cbx_storage::{SyncBatchEvent, collect_sync_batch_blob_hashes, sha256_hex};

use crate::cache::{CachedNodeFingerprint, SyncRuntimeCache};
use crate::e2ee::{E2eeMasterKey, open_e2ee_payload};
use crate::error::SyncError;
use crate::plan_budget::PullBudgetTracker;
use crate::webdav::ConditionalGetResult;

use super::{
    EncryptedBatchPayload, NetworkAttemptCtx, NodeManifest, PeerDiscoveryOutcome, PulledPeerBatch,
    is_safe_node_id, is_valid_sha256_hex,
};

pub(super) struct PullStageOutcome {
    pub(super) pulled_batches: Vec<PulledPeerBatch>,
    pub(super) replay_skipped_peers: BTreeMap<String, i64>,
    pub(super) candidate_peer_fingerprints: BTreeMap<String, Option<CachedNodeFingerprint>>,
    pub(super) pulled_blobs: usize,
    pub(super) truncated_by_budget: bool,
}

pub(super) fn execute_pull_stage(
    ctx: &NetworkAttemptCtx<'_>,
    master_key: &E2eeMasterKey,
    cache: &SyncRuntimeCache,
    discovery: &PeerDiscoveryOutcome,
    force_full_pull: bool,
) -> Result<PullStageOutcome, SyncError> {
    let local_node_id = &ctx.snapshot.local_node_id;
    let mut pulled_batches = Vec::new();
    let mut replay_skipped_peers = BTreeMap::new();
    let mut candidate_peer_fingerprints = BTreeMap::new();
    let mut pulled_blobs = 0usize;
    let mut budget = PullBudgetTracker::new(ctx.max_stage_bytes);

    'peers: for peer_node_id in &discovery.known_nodes {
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
        let replay_done_seq = if force_full_pull {
            0
        } else {
            ctx.snapshot
                .replay_peer_watermarks
                .get(peer_node_id)
                .copied()
                .unwrap_or(0)
        };

        let replay_groups_only = ctx.snapshot.replay_group_clocks && !force_full_pull;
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
                    if !replay_groups_only
                        && let Some(rem) = remote_fp
                        && rem.has_any_signal()
                        && budget.try_admit_fingerprint(peer_node_id, Some(rem))
                    {
                        candidate_peer_fingerprints.insert(peer_node_id.clone(), Some(rem.clone()));
                    }
                    continue;
                }
                ConditionalGetResult::NotFound => {
                    if !replay_groups_only && budget.try_admit_fingerprint(peer_node_id, None) {
                        candidate_peer_fingerprints.insert(peer_node_id.clone(), None);
                    }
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
            if already_consumed && (!replay_groups_only || desc.max_seq <= replay_done_seq) {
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
                batch.events.retain(|ev| ev.group_op.is_some());
                if batch.events.is_empty() {
                    if !replay_skipped_peers.contains_key(peer_node_id)
                        && !budget.try_admit_replay_cursor(
                            peer_node_id,
                            !pulled_batches.is_empty() || !replay_skipped_peers.is_empty(),
                        )?
                    {
                        break 'peers;
                    }
                    replay_skipped_peers.insert(peer_node_id.clone(), desc.max_seq);
                    continue;
                }
            }
            batch.events.sort_by(|a, b| a.hlc_clock.cmp(&b.hlc_clock));
            let candidate_batch = PulledPeerBatch {
                peer_node_id: peer_node_id.clone(),
                max_seq: desc.max_seq,
                events: batch.events,
                is_group_clock_replay: already_consumed,
            };
            let made_progress = !pulled_batches.is_empty() || !replay_skipped_peers.is_empty();
            if !budget.try_admit_batch(&candidate_batch, made_progress)? {
                break 'peers;
            }
            if !already_consumed {
                pulled_blobs += fetch_missing_peer_blobs(ctx, master_key, &candidate_batch.events)?;
            }
            pulled_batches.push(candidate_batch);
        }

        if !replay_groups_only
            && fetched_fp.has_any_signal()
            && budget.try_admit_fingerprint(peer_node_id, Some(&fetched_fp))
        {
            candidate_peer_fingerprints.insert(peer_node_id.clone(), Some(fetched_fp));
        }
    }

    Ok(PullStageOutcome {
        pulled_batches,
        replay_skipped_peers,
        candidate_peer_fingerprints,
        pulled_blobs,
        truncated_by_budget: budget.is_truncated(),
    })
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
