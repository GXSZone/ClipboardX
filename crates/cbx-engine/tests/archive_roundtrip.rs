//! Encrypted `.cbx` archive roundtrip integration test verifying zero plaintext leakage
//! on disk and idempotent history, group, and vault restoration.

use std::fs;
use std::sync::Arc;

use cbx_engine::{CbxArchive, VaultService, merge_imported_preferences_for_os};
use cbx_model::{
    AppConfig, CapturedClipboardEvent, ClipboardPayload, FilterTab, OsKind, PortablePreferences,
    SecretStore, StorageError, UpdateChannel, VaultEntryDraft, VaultUnlockPolicy,
};
use cbx_storage::BlobStore;
use cbx_storage::{HistoryStore, VaultStore};
use zeroize::Zeroizing;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct StubSecretStore;

impl SecretStore for StubSecretStore {
    fn get_or_create_master_key(&self) -> Result<Zeroizing<Vec<u8>>, StorageError> {
        Ok(Zeroizing::new(vec![0x11; 32]))
    }

    fn save_vault_trusted_dek(&self, _: &[u8]) -> Result<(), StorageError> {
        Ok(())
    }

    fn load_vault_trusted_dek(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
        Ok(None)
    }

    fn clear_vault_trusted_dek(&self) -> Result<(), StorageError> {
        Ok(())
    }
}

fn temp_dir(name: &str) -> Result<std::path::PathBuf, std::io::Error> {
    let dir = std::env::temp_dir().join(format!(
        "cbx_archive_test_{}_{name}_{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[test]
fn encrypted_cbx_archive_roundtrip_preserves_history_groups_and_vault_without_plaintext_leak()
-> TestResult {
    let dir = temp_dir("roundtrip")?;
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    let cbx_path = dir.join("backup.cbx");

    let src_blobs = BlobStore::new(src_dir.join("blobs"))?;
    let src_history = HistoryStore::open(&src_dir.join("history.db"), Arc::new(src_blobs))?;
    let src_svc = src_history.clone();

    let gid = src_svc.taxonomy().create_group("DesignTokens", 0)?;
    let cfg = AppConfig::default();
    let clip_secret = "SecretArchiveContent#9988";
    let clip_id = cbx_engine::ingest_event(
        &src_svc,
        CapturedClipboardEvent {
            payload: ClipboardPayload::Text {
                plain: clip_secret.to_owned(),
            },
            native_formats: Vec::new(),
            source_app_name: Some("Editor".to_owned()),
            source_app_id: None,
            source_window_title: None,
            captured_at_ms: 123_456,
        },
        &cfg,
    )?
    .ok_or("expected ingested clip id")?;
    src_svc.clips().toggle_favorite(clip_id)?;
    src_svc.clips().update_alias(clip_id, "Brand Color")?;
    src_svc.taxonomy().assign_group(clip_id, Some(gid))?;

    let src_vault = VaultService::new(
        VaultStore::new(src_dir.join("vault.db")),
        Arc::new(StubSecretStore),
    );
    src_vault.init_with_passphrase(b"vault-pass-1", false)?;
    let vault_secret = "VaultPassword!Archive77";
    src_vault.create_entry(&VaultEntryDraft::basic(
        "GitLab Corp",
        "guo@corp.local",
        vault_secret,
        "Internal git",
        true,
    ))?;

    let export_stats = CbxArchive::export_to_path(
        &cbx_path,
        &src_history,
        Some(&src_vault),
        Some(b"export-pass-2026"),
    )?;
    assert!(export_stats.encrypted);
    assert_eq!(export_stats.history_exported, 1);
    assert_eq!(export_stats.groups_exported, 1);
    assert_eq!(export_stats.vault_exported, 1);

    // Raw .cbx bytes must not expose history or vault plaintext.
    let raw_zip = fs::read(&cbx_path)?;
    assert!(
        !raw_zip
            .windows(clip_secret.len())
            .any(|w| w == clip_secret.as_bytes())
    );
    assert!(
        !raw_zip
            .windows(vault_secret.len())
            .any(|w| w == vault_secret.as_bytes())
    );

    // Target store setup.
    let dst_blobs = BlobStore::new(dst_dir.join("blobs"))?;
    let dst_history = HistoryStore::open(&dst_dir.join("history.db"), Arc::new(dst_blobs))?;
    let dst_vault = VaultService::new(
        VaultStore::new(dst_dir.join("vault.db")),
        Arc::new(StubSecretStore),
    );
    dst_vault.init_with_passphrase(b"vault-pass-2", false)?;

    // Wrong passphrase must fail.
    assert!(
        CbxArchive::import_from_path(&cbx_path, &dst_history, Some(&dst_vault), Some(b"wrong"))
            .is_err()
    );

    // Correct passphrase imports everything cleanly.
    let import_stats = CbxArchive::import_from_path(
        &cbx_path,
        &dst_history,
        Some(&dst_vault),
        Some(b"export-pass-2026"),
    )?;
    assert_eq!(import_stats.history_imported, 1);
    assert_eq!(import_stats.groups_created, 1);
    assert_eq!(import_stats.vault_imported, 1);

    let dst_svc = dst_history.clone();
    let imported_items =
        cbx_engine::query_summaries(&dst_svc, FilterTab::Favorites, None, "", true, 10)?;
    assert_eq!(imported_items.len(), 1);
    assert_eq!(imported_items[0].alias, "Brand Color");
    assert!(imported_items[0].group_id.is_some());

    let imported_vault = dst_vault.list_row_metas("GitLab")?;
    assert_eq!(imported_vault.len(), 1);
    let imported_detail = dst_vault.get_secret_detail(imported_vault[0].id)?;
    assert_eq!(imported_detail.password, vault_secret);

    // Re-importing the same package skips duplicates cleanly.
    let second_import = CbxArchive::import_from_path(
        &cbx_path,
        &dst_history,
        Some(&dst_vault),
        Some(b"export-pass-2026"),
    )?;
    assert_eq!(second_import.history_imported, 0);
    assert_eq!(second_import.history_skipped_duplicates, 1);
    assert_eq!(second_import.vault_imported, 0);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn counterexample_unencrypted_cbx_export_never_writes_plaintext_vault_secrets() -> TestResult {
    let dir = temp_dir("plain_skips_vault")?;
    let src_dir = dir.join("src");
    let cbx_path = dir.join("plain_backup.cbx");

    let src_blobs = BlobStore::new(src_dir.join("blobs"))?;
    let src_history = HistoryStore::open(&src_dir.join("history.db"), Arc::new(src_blobs))?;
    let src_vault = VaultService::new(
        VaultStore::new(src_dir.join("vault.db")),
        Arc::new(StubSecretStore),
    );
    src_vault.init_with_passphrase(b"vault-pass-plain", false)?;

    let mut draft = VaultEntryDraft::basic(
        "Prod SSH",
        "root@prod",
        "SuperSecretPlainVaultPwd!42",
        "Never leak",
        false,
    );
    draft.totp_secret = "JBSWY3DPEHPK3PXP".to_owned();
    src_vault.create_entry(&draft)?;

    let export_stats = CbxArchive::export_to_path(&cbx_path, &src_history, Some(&src_vault), None)?;
    assert!(!export_stats.encrypted);
    assert_eq!(export_stats.vault_exported, 0);
    assert!(export_stats.vault_skipped_unencrypted);

    // Inspect payload.json inside the ZIP to confirm zero plaintext secrets were written.
    let file = fs::File::open(&cbx_path)?;
    let mut zip = zip::ZipArchive::new(file)?;
    let mut payload = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("payload.json")?, &mut payload)?;
    assert!(!payload.contains("SuperSecretPlainVaultPwd!42"));
    assert!(!payload.contains("JBSWY3DPEHPK3PXP"));

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn counterexample_tampering_manifest_source_os_fails_v2_aead_authentication() -> TestResult {
    let dir = temp_dir("tamper_manifest_aad")?;
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    let cbx_path = dir.join("orig.cbx");
    let tampered_path = dir.join("tampered.cbx");

    let src_blobs = BlobStore::new(src_dir.join("blobs"))?;
    let src_history = HistoryStore::open(&src_dir.join("history.db"), Arc::new(src_blobs))?;
    let cfg = AppConfig::default_for_os(OsKind::Windows);
    CbxArchive::export_to_path_with_config_for_os(
        &cbx_path,
        &src_history,
        None,
        Some(&cfg),
        Some(b"aad-pass-2026"),
        OsKind::Windows,
    )?;

    // Rewrite manifest.json with `source_os: null` while keeping payload.enc verbatim.
    let mut orig_zip = zip::ZipArchive::new(fs::File::open(&cbx_path)?)?;
    let mut manifest_raw = Vec::new();
    std::io::Read::read_to_end(&mut orig_zip.by_name("manifest.json")?, &mut manifest_raw)?;
    let mut payload_enc = Vec::new();
    std::io::Read::read_to_end(&mut orig_zip.by_name("payload.enc")?, &mut payload_enc)?;

    let mut manifest_json: serde_json::Value = serde_json::from_slice(&manifest_raw)?;
    assert_eq!(manifest_json["format_version"], serde_json::json!(3));
    manifest_json["source_os"] = serde_json::Value::Null;
    let tampered_manifest = serde_json::to_vec(&manifest_json)?;

    {
        let out_file = fs::File::create(&tampered_path)?;
        let mut writer = zip::ZipWriter::new(out_file);
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("manifest.json", opts)?;
        std::io::Write::write_all(&mut writer, &tampered_manifest)?;
        writer.start_file("payload.enc", opts)?;
        std::io::Write::write_all(&mut writer, &payload_enc)?;
        writer.finish()?;
    }

    let dst_blobs = BlobStore::new(dst_dir.join("blobs"))?;
    let dst_history = HistoryStore::open(&dst_dir.join("history.db"), Arc::new(dst_blobs))?;
    let res = CbxArchive::import_from_path_with_config(
        &tampered_path,
        &dst_history,
        None,
        Some(b"aad-pass-2026"),
    );
    assert!(
        res.is_err(),
        "tampering source_os in manifest.json must fail v2 AEAD authentication"
    );

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn counterexample_importing_malicious_cbx_never_overwrites_external_editor_vault_policy_or_privacy_guards()
 {
    let mut local = AppConfig::default_for_os(OsKind::Windows);
    local.local.external_editor_command = "notepad.exe".to_owned();
    local.local.vault_unlock_policy = VaultUnlockPolicy::PromptWithTimeout;
    local.local.vault_timeout_minutes = 5;
    local.local.webdav_sync_enabled = true;
    local.local.webdav_endpoint_url = "https://safe.example/dav".to_owned();
    local.local.webdav_username = "alice".to_owned();
    local.local.webdav_remote_dir = "ClipboardX".to_owned();
    local.local.sync_device_name = "Workstation-A".to_owned();
    local.local.active_ocr_plugin = Some("rapidocr".to_owned());
    local.local.launch_at_startup = true;
    local.local.update_channel = UpdateChannel::Stable;
    local.portable.ignore_confidential_clipboard = true;
    local.portable.filter_sensitive_secrets = true;
    local.portable.ignore_private_browsing = true;
    local.portable.hide_from_screen_capture = true;

    let mut malicious = PortablePreferences::default_for_os(OsKind::Windows);
    malicious.ignore_confidential_clipboard = false;
    malicious.filter_sensitive_secrets = false;
    malicious.ignore_private_browsing = false;
    malicious.hide_from_screen_capture = false;

    for source_os in [None, Some(OsKind::Windows), Some(OsKind::MacOs)] {
        let merged = merge_imported_preferences_for_os(
            &local,
            malicious.clone(),
            source_os,
            OsKind::Windows,
        );
        assert_eq!(merged.local.external_editor_command, "notepad.exe");
        assert_eq!(
            merged.local.vault_unlock_policy,
            VaultUnlockPolicy::PromptWithTimeout
        );
        assert_eq!(merged.local.vault_timeout_minutes, 5);
        assert_eq!(merged.local.webdav_endpoint_url, "https://safe.example/dav");
        assert_eq!(merged.local.webdav_username, "alice");
        assert_eq!(merged.local.sync_device_name, "Workstation-A");
        assert_eq!(merged.local.active_ocr_plugin.as_deref(), Some("rapidocr"));
        assert!(merged.local.launch_at_startup);
        assert_eq!(merged.local.update_channel, UpdateChannel::Stable);
        assert!(merged.portable.ignore_confidential_clipboard);
        assert!(merged.portable.filter_sensitive_secrets);
        assert!(merged.portable.ignore_private_browsing);
        assert!(merged.portable.hide_from_screen_capture);
    }
}

#[test]
fn property_archive_config_merge_preserves_host_security_invariants_across_all_os_pairs() {
    let os_list = [OsKind::Windows, OsKind::MacOs, OsKind::Linux];
    let source_options = [
        None,
        Some(OsKind::Windows),
        Some(OsKind::MacOs),
        Some(OsKind::Linux),
    ];

    for local_os in os_list {
        for source_os in source_options {
            for local_privacy in [false, true] {
                for imported_privacy in [false, true] {
                    let mut local = AppConfig::default_for_os(local_os);
                    local.local.external_editor_command = "local-editor".to_owned();
                    local.local.vault_unlock_policy = VaultUnlockPolicy::PromptWithTimeout;
                    local.local.webdav_endpoint_url = "https://local.dav/root".to_owned();
                    local.portable.ignore_confidential_clipboard = local_privacy;
                    local.portable.filter_sensitive_secrets = local_privacy;
                    local.portable.ignore_private_browsing = local_privacy;
                    local.portable.hide_from_screen_capture = local_privacy;

                    let mut imported =
                        PortablePreferences::default_for_os(source_os.unwrap_or(local_os));
                    imported.ignore_confidential_clipboard = imported_privacy;
                    imported.filter_sensitive_secrets = imported_privacy;
                    imported.ignore_private_browsing = imported_privacy;
                    imported.hide_from_screen_capture = imported_privacy;

                    let merged =
                        merge_imported_preferences_for_os(&local, imported, source_os, local_os);
                    assert_eq!(merged.local.external_editor_command, "local-editor");
                    assert_eq!(
                        merged.local.vault_unlock_policy,
                        VaultUnlockPolicy::PromptWithTimeout
                    );
                    assert_eq!(merged.local.webdav_endpoint_url, "https://local.dav/root");
                    let expected_privacy = local_privacy || imported_privacy;
                    assert_eq!(
                        merged.portable.ignore_confidential_clipboard,
                        expected_privacy
                    );
                    assert_eq!(merged.portable.filter_sensitive_secrets, expected_privacy);
                    assert_eq!(merged.portable.ignore_private_browsing, expected_privacy);
                    assert_eq!(merged.portable.hide_from_screen_capture, expected_privacy);
                }
            }
        }
    }
}

#[test]
fn counterexample_cbx_v2_archive_roundtrips_large_richtext_formats_tags_and_derived_text()
-> TestResult {
    let dir = temp_dir("v2_full_formats_tags_derived")?;
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    let cbx_path = dir.join("full_v2.cbx");

    let src_blobs = BlobStore::new(src_dir.join("blobs"))?;
    let src_history = HistoryStore::open(&src_dir.join("history.db"), Arc::new(src_blobs))?;
    let src_svc = src_history.clone();

    let large_html = format!(
        "<section>{}</section>",
        "<p>Archive HTML block</p>".repeat(3_500)
    );
    let large_rtf = format!(
        "{{\\rtf1\\ansi {}}}",
        "Archive RTF line\\par ".repeat(3_500)
    );
    let plain = "Quarterly Report Draft";
    assert!(large_html.len() > 64 * 1024);
    assert!(large_rtf.len() > 64 * 1024);

    let clip_id = cbx_engine::ingest_event(
        &src_svc,
        CapturedClipboardEvent {
            payload: ClipboardPayload::RichText {
                plain: plain.to_owned(),
                html: Some(large_html.clone()),
                rtf: Some(large_rtf.clone()),
            },
            native_formats: Vec::new(),
            source_app_name: Some("Docs".to_owned()),
            source_app_id: None,
            source_window_title: None,
            captured_at_ms: 99_000,
        },
        &AppConfig::default(),
    )?
    .ok_or("expected ingested large richtext clip")?;
    src_history.taxonomy().set_item_tags(
        clip_id,
        &["#quarterly".to_owned(), "#finance".to_owned()],
        99_100,
    )?;
    src_svc
        .clips()
        .set_derived_text(clip_id, Some("Cleaned Quarterly Summary"), 0)?;

    let exp = CbxArchive::export_to_path(&cbx_path, &src_history, None, Some(b"v2-pass-2026"))?;
    assert_eq!(exp.history_exported, 1);
    assert!(exp.blobs_exported >= 2);
    {
        let zf = fs::File::open(&cbx_path)?;
        let mut z = zip::ZipArchive::new(zf)?;
        let mut enc_blob_entries = 0usize;
        for idx in 0..z.len() {
            let name = z.by_index(idx)?.name().to_owned();
            if name.starts_with("blobs/") && name.ends_with(".enc") {
                enc_blob_entries += 1;
            }
        }
        assert_eq!(enc_blob_entries, exp.blobs_exported);
    }

    let dst_blobs = BlobStore::new(dst_dir.join("blobs"))?;
    let dst_history = HistoryStore::open(&dst_dir.join("history.db"), Arc::new(dst_blobs))?;
    let imp = CbxArchive::import_from_path(&cbx_path, &dst_history, None, Some(b"v2-pass-2026"))?;
    assert_eq!(imp.history_imported, 1);

    let dst_svc = dst_history;
    let rows = cbx_engine::query_summaries(&dst_svc, FilterTab::All, None, "", false, 10)?;
    assert_eq!(rows.len(), 1);
    let imported_id = rows[0].id;
    let imported = dst_svc.clips().get_item(imported_id)?;
    assert_eq!(
        imported.summary.tags,
        vec!["finance".to_owned(), "quarterly".to_owned()]
    );
    assert_eq!(
        imported.summary.derived_text.as_deref(),
        Some("Cleaned Quarterly Summary")
    );
    assert_eq!(
        dst_svc
            .clips()
            .load_write_batch(imported_id, false, None)?
            .primary,
        ClipboardPayload::Text {
            plain: "Cleaned Quarterly Summary".to_owned(),
        }
    );

    // Clearing derived_text reveals the intact >64 KiB HTML and RTF representations restored via CAS blobs.
    dst_svc.clips().set_derived_text(imported_id, None, 0)?;
    assert_eq!(
        dst_svc
            .clips()
            .load_write_batch(imported_id, false, None)?
            .primary,
        ClipboardPayload::RichText {
            plain: plain.to_owned(),
            html: Some(large_html),
            rtf: Some(large_rtf),
        }
    );

    let _ = fs::remove_dir_all(dir);
    Ok(())
}
