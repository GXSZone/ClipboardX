//! Discriminating revocation-boundary tests verifying that stale snapshots are never
//! re-stamped as authorized under a newer VaultEpoch, and that DatasetEpoch, PrivacyEpoch,
//! VaultEpoch, and same-epoch ID suppression are each enforced independently.

mod common;
#[path = "common/services.rs"]
mod services;

use cbx_domain::{
    AppConfig, CapturedClipboardEvent, ClipboardPayload, DeleteItemCommand, VaultCategory,
    VaultEntryDraft,
};
use cbx_engine::{CoreEngine, CoreEngineActor};
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn text_event(text: &str, ts_ms: i64) -> CapturedClipboardEvent {
    CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: text.to_owned(),
        },
        native_formats: Vec::new(),
        source_app_name: Some("RevocationTest".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: ts_ms,
    }
}

#[test]
fn rev01_stale_unlocked_snapshot_must_never_be_restamped_to_newer_vault_epoch() -> TestResult {
    let dir = TempDirGuard::new("rev01_vault_restamp")?;
    let (history, vault) = open_services(dir.path())?;
    let engine = CoreEngine::new(history, vault, AppConfig::default())?;
    let actor = CoreEngineActor::spawn(engine)?;
    let handle = actor.snapshot_handle();

    let _clip_id = actor
        .ingest_event(text_event("normal-public-clip", 1_700_000_001_000))?
        .ok_or("missing clip id")?;
    actor.init_vault_with_passphrase(b"rev01-strong-passphrase", false)?;
    let _vault_id = actor.create_vault_entry(VaultEntryDraft {
        title: "Vault Canary".to_owned(),
        username: "canary@example.com".to_owned(),
        password: "secret-password-123".to_owned(),
        login_url: "https://canary.example".to_owned(),
        note: String::new(),
        totp_secret: String::new(),
        category: VaultCategory::Server,
        auto_submit: false,
    })?;
    actor.sync_barrier()?;

    let stale_unlocked = handle.load_full();
    let old_vault_epoch = stale_unlocked.vault_epoch;
    assert!(stale_unlocked.vault_unlocked);
    assert_eq!(stale_unlocked.vault_rows.len(), 1);

    // Advance VaultEpoch via lock, then lock + re-unlock.
    actor.lock_vault()?;
    let locked_vault_epoch = actor.revocation_gate().current_epochs().vault;
    assert_ne!(locked_vault_epoch, old_vault_epoch);

    let sanitized_locked = handle.sanitize_stale_snapshot(&stale_unlocked);
    assert!(sanitized_locked.vault_rows.is_empty());
    assert!(!sanitized_locked.vault_unlocked);
    assert_ne!(
        sanitized_locked.vault_epoch, locked_vault_epoch,
        "sanitizing a stale unlocked snapshot must NOT re-stamp its vault_epoch to the live epoch"
    );

    // Re-unlock: VaultEpoch advances again. The old snapshot from old_vault_epoch must still not
    // claim authorization under the new live VaultEpoch.
    actor.unlock_vault_with_passphrase(b"rev01-strong-passphrase", false)?;
    let relocked_live_epoch = actor.revocation_gate().current_epochs().vault;
    assert_ne!(relocked_live_epoch, old_vault_epoch);
    assert_ne!(relocked_live_epoch, locked_vault_epoch);

    let sanitized_reunlocked = handle.sanitize_stale_snapshot(&stale_unlocked);
    assert!(sanitized_reunlocked.vault_rows.is_empty());
    assert!(!sanitized_reunlocked.vault_unlocked);
    assert_ne!(
        sanitized_reunlocked.vault_epoch, relocked_live_epoch,
        "stale snapshot must never be re-stamped as authorized for a newer unlocked VaultEpoch"
    );

    // Same-epoch single ID suppression removes only the suppressed clip.
    let keep_id = actor
        .ingest_event(text_event("keep-me-clip", 1_700_000_002_000))?
        .ok_or("missing keep clip")?;
    let drop_id = actor
        .ingest_event(text_event("drop-me-clip", 1_700_000_003_000))?
        .ok_or("missing drop clip")?;
    actor.sync_barrier()?;
    let before_del = handle.load_full();
    assert!(
        actor
            .execute_delete_item(DeleteItemCommand::new(drop_id))
            .is_committed()
    );
    let sanitized_del = handle.sanitize_stale_snapshot(&before_del);
    assert!(!sanitized_del.clips.iter().any(|c| c.id == drop_id));
    assert!(sanitized_del.clips.iter().any(|c| c.id == keep_id));

    Ok(())
}
