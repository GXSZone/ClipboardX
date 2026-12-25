//! Projection byte-budget, incremental hidden publication, and revocation gate integration
//! and property tests.
//!
//! Verifies that retaining stale `Arc<RenderSnapshot>` and `Arc<FirstScreenProjection>` handles
//! across item deletion, vault lock, privacy tightening, and dataset reload yields zero leaked
//! markers on replay or authorization, and that extreme inputs stay within `<= 40` rows and
//! `<= 128 KiB`.

mod common;
#[path = "common/services.rs"]
mod services;

use std::collections::HashSet;

use cbx_domain::{
    AppConfig, CapturedClipboardEvent, ClipboardPayload, FIRST_SCREEN_MAX_BYTES,
    FIRST_SCREEN_MAX_ITEMS, VaultCategory, VaultEntryDraft,
};
use cbx_engine::{CoreEngine, CoreEngineActor};
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn open_test_engine(
    dir: &TempDirGuard,
    cfg: AppConfig,
) -> Result<CoreEngine, Box<dyn std::error::Error>> {
    let (history, vault) = open_services(dir.path())?;
    Ok(CoreEngine::new(history, vault, cfg)?)
}

fn text_event(text: &str, ts_ms: i64) -> CapturedClipboardEvent {
    CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: text.to_owned(),
        },
        native_formats: Vec::new(),
        source_app_name: Some("Editor".to_owned()),
        source_app_id: Some("editor.app".to_owned()),
        source_window_title: Some("Secret Window Title".to_owned()),
        captured_at_ms: ts_ms,
    }
}

#[test]
fn counterexample_stale_snapshots_never_leak_after_delete_lock_privacy_or_dataset_switch()
-> TestResult {
    let dir = TempDirGuard::new("proj_revocation")?;
    let mut cfg = AppConfig::default();
    cfg.portable.mask_sensitive_preview = false;
    let engine = open_test_engine(&dir, cfg.clone())?;
    let actor = CoreEngineActor::spawn(engine)?;
    let handle = actor.snapshot_handle();
    let gate = actor.revocation_gate();

    let secret_marker = "sk-live-CANARY_SECRET_TOKEN_98765432109876543210";
    let normal_marker = "normal-row-visible-before-switch";
    let secret_id = actor
        .ingest_event(text_event(secret_marker, 1_700_000_001_000))?
        .ok_or("missing secret clip id")?;
    let normal_id = actor
        .ingest_event(text_event(normal_marker, 1_700_000_002_000))?
        .ok_or("missing normal clip id")?;

    actor.init_vault_with_passphrase(b"correct-horse-battery-staple", false)?;
    let vault_id = actor.create_vault_entry(VaultEntryDraft {
        title: "Production Vault Canary".to_owned(),
        username: "admin@canary.example".to_owned(),
        password: "super-secret-pass".to_owned(),
        login_url: "https://canary.example".to_owned(),
        note: String::new(),
        totp_secret: String::new(),
        category: VaultCategory::Server,
        auto_submit: false,
    })?;
    actor.sync_barrier()?;

    let stale_snap = handle.load_full();
    let stale_first = handle.load_first_screen();
    assert!(stale_snap.confirmed);
    assert!(stale_first.confirmed);
    assert!(stale_snap.clips.iter().any(|c| c.id == secret_id));
    assert!(stale_snap.vault_unlocked);
    assert!(stale_snap.vault_rows.iter().any(|v| v.id == vault_id));

    // 1. Delete `secret_id`: stale replay must hide it and reject preview/paste authorization.
    assert!(
        actor
            .execute_delete_item(cbx_domain::DeleteItemCommand::new(secret_id))
            .is_committed()
    );
    let replayed_after_del = handle.sanitize_stale_snapshot(&stale_snap);
    let replayed_first_after_del = handle.sanitize_stale_first_screen(&stale_first);
    assert!(
        !replayed_after_del.clips.iter().any(|c| c.id == secret_id),
        "deleted item must never appear in replayed stale render snapshot"
    );
    assert!(
        !replayed_first_after_del
            .clips
            .iter()
            .any(|c| c.id == secret_id),
        "deleted item must never appear in replayed stale first-screen projection"
    );
    assert!(
        !gate.authorize_clip_access(
            secret_id,
            stale_snap.dataset_epoch,
            stale_snap.privacy_epoch
        ),
        "preview/paste authorization must reject deleted clip ID"
    );
    assert!(
        gate.authorize_clip_access(
            normal_id,
            stale_snap.dataset_epoch,
            stale_snap.privacy_epoch
        ),
        "unaffected clip remains authorized before privacy/dataset change"
    );

    // 2. Lock vault: stale replay must strip vault rows and reject old VaultEpoch.
    actor.lock_vault()?;
    let replayed_after_lock = handle.sanitize_stale_snapshot(&stale_snap);
    assert!(
        replayed_after_lock.vault_rows.is_empty() && !replayed_after_lock.vault_unlocked,
        "stale snapshot replay must strip vault rows immediately on lock"
    );
    assert!(
        !gate.authorize_vault_access(vault_id, stale_snap.dataset_epoch, stale_snap.vault_epoch),
        "stale VaultEpoch must be rejected for preview/copy/autofill"
    );

    // 3. Re-ingest sensitive text, retain unmasked snapshot, then tighten privacy settings.
    let secret_id2 = actor
        .ingest_event(text_event(secret_marker, 1_700_000_003_000))?
        .ok_or("missing re-ingested secret clip id")?;
    actor.sync_barrier()?;
    let stale_unmasked = handle.load_full();
    assert!(
        stale_unmasked
            .clips
            .iter()
            .any(|c| c.id == secret_id2 && c.preview_text.contains(secret_marker))
    );

    let mut tightened = cfg.clone();
    tightened.portable.mask_sensitive_preview = true;
    actor.update_config(tightened)?;
    actor.sync_barrier()?;

    let replayed_after_privacy = handle.sanitize_stale_snapshot(&stale_unmasked);
    assert!(
        !replayed_after_privacy.confirmed && replayed_after_privacy.clips.is_empty(),
        "stale unmasked snapshot must be invalidated after privacy tightening"
    );
    assert!(
        !gate.authorize_clip_access(
            secret_id2,
            stale_unmasked.dataset_epoch,
            stale_unmasked.privacy_epoch,
        ),
        "old PrivacyEpoch must be rejected for preview/paste"
    );
    let fresh_first = handle.load_first_screen();
    assert!(fresh_first.confirmed);
    for row in fresh_first.clips.iter() {
        assert!(
            !row.preview_text.contains(secret_marker),
            "redacted first-screen projection must never contain raw secret marker"
        );
        assert!(
            !row.meta_json.contains("Secret Window Title") || row.id != secret_id2,
            "redacted sensitive row must strip raw window title metadata"
        );
    }

    // 4. Dataset reload bumps DatasetEpoch: all older handles become inert.
    let pre_reload_snap = handle.load_full();
    actor.reload_from_storage()?;
    assert!(
        handle.load_full().dataset_epoch > pre_reload_snap.dataset_epoch,
        "dataset reload must advance DatasetEpoch"
    );
    let replayed_after_switch = handle.sanitize_stale_snapshot(&pre_reload_snap);
    assert!(!replayed_after_switch.confirmed && replayed_after_switch.clips.is_empty());
    assert!(
        !gate.authorize_clip_access(
            normal_id,
            pre_reload_snap.dataset_epoch,
            pre_reload_snap.privacy_epoch,
        ),
        "old DatasetEpoch must be rejected after reload / dataset switch"
    );

    actor.shutdown();
    Ok(())
}

#[test]
fn property_first_screen_bounds_hold_for_empty_huge_text_large_images_and_hidden_captures()
-> TestResult {
    let dir = TempDirGuard::new("proj_first_screen_bounds")?;
    let mut cfg = AppConfig::default();
    cfg.portable.mask_sensitive_preview = true;
    let engine = open_test_engine(&dir, cfg)?;
    let actor = CoreEngineActor::spawn(engine)?;

    let empty_first = actor.current_first_screen();
    assert!(empty_first.is_confirmed_empty());
    assert_eq!(empty_first.projected_bytes, 0);

    actor.set_ui_visible(false);
    let huge_text = format!("MEGA_{}", "中".repeat(80_000));
    let _ = actor.ingest_event(text_event(&huge_text, 1_700_000_010_000))?;

    // Pre-encoded valid 1x1 RGBA PNG (#FF00AA) without adding extra dev-dependency crates.
    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xE0, 0xAA, 0x03, 0x00, 0x04, 0xAC, 0x02, 0xA8, 0x81, 0xB6, 0x5C, 0x9A, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let _ = actor.ingest_event(CapturedClipboardEvent {
        payload: ClipboardPayload::Image {
            png_bytes,
            width: 1,
            height: 1,
        },
        native_formats: Vec::new(),
        source_app_name: Some("Paint".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: 1_700_000_011_000,
    })?;

    for idx in 0..60_i64 {
        let _ = actor.ingest_event(text_event(
            &format!("hidden-row-{idx:03}"),
            1_700_000_020_000 + idx,
        ))?;
    }
    actor.sync_barrier()?;

    let hidden_first = actor.current_first_screen();
    assert!(hidden_first.confirmed);
    assert!(hidden_first.clips.len() <= FIRST_SCREEN_MAX_ITEMS);
    assert_eq!(hidden_first.clips.len(), FIRST_SCREEN_MAX_ITEMS);
    assert!(hidden_first.projected_bytes <= FIRST_SCREEN_MAX_BYTES);
    assert_eq!(hidden_first.clips[0].preview_text, "hidden-row-059");

    let mut seen_ids = HashSet::new();
    for row in hidden_first.clips.iter() {
        assert!(seen_ids.insert(row.id), "duplicate stable ID {:?}", row.id);
    }

    actor.shutdown();
    Ok(())
}
