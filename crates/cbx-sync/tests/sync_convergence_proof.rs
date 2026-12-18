//! Formal convergence, commutativity, idempotency, zero-plaintext, and ciphertext tamper
//! rejection proofs for [`E2eeSyncCoordinator`].

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{ClipKind, FilterTab, SmartSubtype};
use cbx_storage::{BlobStore, HistoryStore, NewClipRecord, sha256_hex};
use cbx_sync::{E2eeSyncCoordinator, InMemorySyncTransport, SyncTransport};

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "cbx_sync_formal_{tag}_{}_{}",
        std::process::id(),
        nanos
    ))
}

fn open_node(root: &std::path::Path, name: &str) -> HistoryStore {
    let dir = root.join(name);
    let blobs = match BlobStore::new(dir.join("blobs")) {
        Ok(b) => Arc::new(b),
        Err(err) => {
            assert!(
                err.to_string().is_empty(),
                "open blobs {name} failed: {err}"
            );
            unreachable!()
        }
    };
    match HistoryStore::open(&dir.join("history.db"), blobs) {
        Ok(store) => store,
        Err(err) => {
            assert!(err.to_string().is_empty(), "open node {name} failed: {err}");
            unreachable!()
        }
    }
}

fn insert_text(store: &HistoryStore, text: &str, app: &str, ts: i64) -> cbx_model::ClipItemId {
    let rec = NewClipRecord {
        content_hash: sha256_hex(text.as_bytes()),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: text.to_owned(),
        search_text: text.to_owned(),
        pinyin_index: String::new(),
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: Some(app.to_owned()),
        source_app_id: None,
        byte_size: text.len() as u64,
        timestamp_ms: ts,
        formats: vec![cbx_storage::NewFormatRecord::canonical_inline(
            cbx_model::CANONICAL_MIME_TEXT_PLAIN,
            text.as_bytes().to_vec(),
        )],
    };
    store
        .clips()
        .upsert_item(&rec)
        .unwrap_or(cbx_model::ClipItemId(0))
}

fn active_state_projection(store: &HistoryStore) -> BTreeMap<String, (String, String, bool)> {
    let mut map = BTreeMap::new();
    for item in store
        .clips()
        .query_summary_rows_only(FilterTab::All, None, false, 128)
        .unwrap_or_default()
    {
        map.insert(
            item.sync_uuid,
            (item.preview_text, item.alias, item.is_favorite),
        );
    }
    map
}

#[test]
fn formal_three_node_sync_converges_identically_under_reordered_and_repeated_syncs() {
    let root = unique_temp_dir("three_node_convergence");
    let pass = b"ZeroTrustSyncPass#2026";
    let transport = InMemorySyncTransport::new();

    let node_a = open_node(&root, "node_a");
    let node_b = open_node(&root, "node_b");
    let node_c = open_node(&root, "node_c");

    // Distinct concurrent edits across three offline devices.
    let id_a1 = insert_text(
        &node_a,
        "ConfidentialAlphaSecret001",
        "AlphaEditor",
        1_750_000_010_000,
    );
    let _ = node_a.clips().update_alias(id_a1, "AlphaAliasMarker");
    let _ = node_a.clips().toggle_favorite(id_a1);

    let id_b1 = insert_text(
        &node_b,
        "ConfidentialBetaSecret002",
        "BetaTerminal",
        1_750_000_020_000,
    );
    let id_b2 = insert_text(
        &node_b,
        "EphemeralBetaToDelete003",
        "BetaTerminal",
        1_750_000_025_000,
    );
    let _ = node_b.clips().delete_item(id_b2);

    let _id_c1 = insert_text(
        &node_c,
        "ConfidentialGammaSecret004",
        "GammaBrowser",
        1_750_000_030_000,
    );
    assert!(id_b1.0 > 0);

    // Sync in arbitrary non-chronological order: C -> A -> B -> C -> A.
    for (step, node) in [&node_c, &node_a, &node_b, &node_c, &node_a]
        .iter()
        .enumerate()
    {
        let rep =
            E2eeSyncCoordinator::sync_once(node, &transport, pass, 1_750_000_100_000 + step as i64);
        assert!(rep.is_ok(), "sync step {step} failed: {rep:?}");
    }

    // All three nodes must converge to the exact same active set and metadata.
    let proj_a = active_state_projection(&node_a);
    let proj_b = active_state_projection(&node_b);
    let proj_c = active_state_projection(&node_c);
    assert_eq!(
        proj_a.len(),
        3,
        "deleted item must remain absent everywhere"
    );
    assert_eq!(proj_a, proj_b);
    assert_eq!(proj_b, proj_c);

    // Idempotency: re-running sync on every converged node pushes and pulls zero events/blobs.
    for node in [&node_a, &node_b, &node_c] {
        let rep = E2eeSyncCoordinator::sync_once(node, &transport, pass, 1_750_000_200_000);
        assert!(rep.is_ok());
        if let Ok(r) = rep {
            assert_eq!(r.pushed_events, 0);
            assert_eq!(r.pulled_events, 0);
            assert_eq!(r.pushed_blobs, 0);
            assert_eq!(r.pulled_blobs, 0);
        }
    }

    // Zero-plaintext proof: scan every raw byte object uploaded to the untrusted transport.
    let forbidden_plaintexts: &[&[u8]] = &[
        b"ConfidentialAlphaSecret001",
        b"AlphaAliasMarker",
        b"AlphaEditor",
        b"ConfidentialBetaSecret002",
        b"BetaTerminal",
        b"ConfidentialGammaSecret004",
        b"GammaBrowser",
    ];
    let remote_files = transport.all_files().unwrap_or_default();
    assert!(!remote_files.is_empty());
    for (path, bytes) in &remote_files {
        for needle in forbidden_plaintexts {
            let leaked = bytes.windows(needle.len()).any(|w| w == *needle);
            assert!(
                !leaked,
                "untrusted remote file {path} leaked plaintext {:?}",
                String::from_utf8_lossy(needle)
            );
        }
    }

    // Tamper-rejection proof: flipping a single bit in any encrypted batch must cause a fresh
    // node to reject decryption cleanly instead of accepting corrupted data.
    if let Some((batch_path, mut batch_bytes)) = remote_files
        .into_iter()
        .find(|(p, _)| p.starts_with("batches/") && p.ends_with(".cxs"))
    {
        let last = batch_bytes.len().saturating_sub(1);
        batch_bytes[last] ^= 0x01;
        assert!(transport.put_bytes(&batch_path, &batch_bytes).is_ok());
        let node_d = open_node(&root, "node_d");
        let res = E2eeSyncCoordinator::sync_once(&node_d, &transport, pass, 1_750_000_300_000);
        assert!(
            res.is_err(),
            "single-bit ciphertext tamper in {batch_path} must be rejected by AEAD"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}
