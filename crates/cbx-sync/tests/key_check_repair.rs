//! Regression coverage for missing `key_check.cxs` repair: a wrong passphrase must never bind the
//! repository verifier; only a passphrase proven against existing encrypted objects may repair it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cbx_domain::NewFormatRecord;
use cbx_domain::{BlobStorePort, CANONICAL_MIME_TEXT_PLAIN, ClipKind, SmartSubtype};
use cbx_storage::{BlobStore, HistoryStore, NewClipRecord};
use cbx_sync::{E2eeSyncCoordinator, InMemorySyncTransport, SyncError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "cbx_sync_kc_{label}_{}_{}",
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

#[test]
fn missing_key_check_requires_proof_of_key_before_repair() -> TestResult {
    let pass = b"correct-sync-passphrase";
    let wrong = b"wrong-sync-passphrase!!";
    let transport = InMemorySyncTransport::new();
    let dir_a = TempDirGuard::new("kc_a")?;
    let store_a = open_device_store(&dir_a)?;
    // Device A bootstraps the repository and pushes one item so manifest.cxs exists remotely.
    store_a.clips().upsert_item(&NewClipRecord {
        content_hash: "kc-item-a".to_owned(),
        kind: ClipKind::Text,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: "hello".to_owned(),
        search_text: "hello".to_owned(),
        pinyin_index: String::new(),
        thumb_ref: None,
        meta_json: "{}".to_owned(),
        source_app_name: None,
        source_app_id: None,
        byte_size: 5,
        timestamp_ms: 1_000,
        formats: vec![NewFormatRecord::canonical_inline(
            CANONICAL_MIME_TEXT_PLAIN,
            b"hello".to_vec(),
        )],
    })?;
    E2eeSyncCoordinator::sync_once(&store_a, &transport, pass, 1_100)?;
    assert!(transport.raw_file("key_check.cxs")?.is_some());
    assert!(transport.raw_file("manifest.cxs")?.is_some());

    // Simulate the server losing key_check.cxs while repo_meta.json and manifest.cxs survive.
    assert!(transport.remove_file("key_check.cxs")?);

    let dir_b = TempDirGuard::new("kc_b")?;
    let store_b = open_device_store(&dir_b)?;

    // 1. Wrong passphrase must be rejected against existing encrypted objects and must NOT bind
    //    key_check.cxs to the wrong key.
    let wrong_res = E2eeSyncCoordinator::sync_once(&store_b, &transport, wrong, 1_200);
    assert!(
        matches!(wrong_res, Err(SyncError::InvalidPassphrase(_))),
        "wrong passphrase must not repair key_check.cxs, got {wrong_res:?}"
    );
    assert!(
        transport.raw_file("key_check.cxs")?.is_none(),
        "a wrong passphrase must never publish a verifier"
    );

    // 2. Correct passphrase proves knowledge via manifest.cxs and repairs the missing verifier.
    let ok = E2eeSyncCoordinator::sync_once(&store_b, &transport, pass, 1_300)?;
    assert_eq!(ok.pulled_events, 1);
    assert!(
        transport.raw_file("key_check.cxs")?.is_some(),
        "the verified passphrase repairs the missing verifier"
    );

    // 3. With the verifier restored under the correct key, a wrong passphrase on a fresh device
    //    fails through the normal key_check path.
    let dir_c = TempDirGuard::new("kc_c")?;
    let store_c = open_device_store(&dir_c)?;
    assert!(matches!(
        E2eeSyncCoordinator::sync_once(&store_c, &transport, wrong, 1_400),
        Err(SyncError::InvalidPassphrase(_))
    ));
    Ok(())
}
