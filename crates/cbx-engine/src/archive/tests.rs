use super::codec::SALT_LEN;

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use cbx_domain::{SecretStore, StorageError};
use cbx_storage::BlobStore;
use cbx_storage::VaultStore;

use super::*;

struct TestSecretStore;

impl SecretStore for TestSecretStore {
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

fn temp_archive_dir(label: &str) -> Result<PathBuf, std::io::Error> {
    let dir = std::env::temp_dir().join(format!(
        "cbx_archive_unit_{label}_{}_{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn open_test_history(dir: &Path) -> Result<HistoryStore, Box<dyn std::error::Error>> {
    let blobs = BlobStore::new(dir.join("blobs"))?;
    Ok(HistoryStore::open(
        &dir.join("history.db"),
        Arc::new(blobs),
    )?)
}

fn write_test_zip(
    path: &Path,
    entries: &[(&str, &[u8])],
) -> Result<(), Box<dyn std::error::Error>> {
    let file = File::create(path)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, content) in entries {
        zip.start_file(*name, opts)?;
        zip.write_all(content)?;
    }
    zip.finish()?;
    Ok(())
}

#[test]
fn read_zip_entry_bounded_rejects_oversized_stream_and_allows_exact_limit()
-> Result<(), Box<dyn std::error::Error>> {
    let exact = vec![b'x'; 4096];
    let mut exact_cursor = Cursor::new(exact.clone());
    let ok = read_zip_entry_bounded(&mut exact_cursor, "payload.json", 4096)?;
    assert_eq!(ok, exact);

    // An infinite stream must terminate immediately at max_bytes + 1 without OOM.
    let mut infinite = std::io::repeat(b'A');
    let err = read_zip_entry_bounded(&mut infinite, "payload.json", 4096);
    assert!(matches!(err, Err(ArchiveError::InvalidFormat(_))));
    Ok(())
}

#[test]
fn import_rejects_oversized_manifest_and_payload_zip_bombs()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = temp_archive_dir("zip_bomb")?;
    let history = open_test_history(&dir.join("db"))?;

    // 1. Oversized manifest.json (> 1 MiB uncompressed, highly compressed in ZIP).
    let huge_manifest_path = dir.join("manifest_bomb.cbx");
    let huge_manifest = vec![b' '; (MAX_MANIFEST_BYTES as usize) + 64];
    write_test_zip(&huge_manifest_path, &[("manifest.json", &huge_manifest)])?;
    let manifest_err = CbxArchive::import_from_path(&huge_manifest_path, &history, None, None);
    assert!(matches!(
        manifest_err,
        Err(ClipboardXError::Archive(ArchiveError::InvalidFormat(ref msg)))
            if msg.message().contains("exceeds maximum allowed size")
    ));

    // 2. Oversized plaintext payload.json rejected via configurable payload limit.
    let plain_manifest = serde_json::to_vec(&CbxManifest {
        format_version: 1,
        created_at_ms: 0,
        encrypted: false,
        history_count: 0,
        group_count: 0,
        vault_count: 0,
        blob_count: 0,
        includes_config: false,
        source_os: None,
        salt_hex: None,
        nonce_hex: None,
    })?;
    let huge_plain = vec![b' '; 64 * 1024];
    let plain_bomb_path = dir.join("plain_payload_bomb.cbx");
    write_test_zip(
        &plain_bomb_path,
        &[
            ("manifest.json", &plain_manifest),
            ("payload.json", &huge_plain),
        ],
    )?;
    let plain_err = CbxArchive::import_from_path_with_limits(
        &plain_bomb_path,
        &history,
        None,
        None,
        MAX_MANIFEST_BYTES,
        1024,
    );
    assert!(matches!(
        plain_err,
        Err(ClipboardXError::Archive(ArchiveError::InvalidFormat(ref msg)))
            if msg.message().contains("exceeds maximum allowed size")
    ));

    // 3. Oversized encrypted payload.enc rejected before AEAD decryption.
    let enc_manifest = serde_json::to_vec(&CbxManifest {
        format_version: 1,
        created_at_ms: 0,
        encrypted: true,
        history_count: 0,
        group_count: 0,
        vault_count: 0,
        blob_count: 0,
        includes_config: false,
        source_os: None,
        salt_hex: Some(hex::encode([0xAAu8; SALT_LEN])),
        nonce_hex: Some(hex::encode([0xBBu8; NONCE_LEN])),
    })?;
    let enc_bomb_path = dir.join("enc_payload_bomb.cbx");
    write_test_zip(
        &enc_bomb_path,
        &[
            ("manifest.json", &enc_manifest),
            ("payload.enc", &huge_plain),
        ],
    )?;
    let enc_err = CbxArchive::import_from_path_with_limits(
        &enc_bomb_path,
        &history,
        None,
        Some(b"test-pass"),
        MAX_MANIFEST_BYTES,
        1024,
    );
    assert!(matches!(
        enc_err,
        Err(ClipboardXError::Archive(ArchiveError::InvalidFormat(ref msg)))
            if msg.message().contains("exceeds maximum allowed size")
    ));

    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn export_uses_unique_temp_and_exports_over_2000_vault_entries_cleanly()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = temp_archive_dir("vault_over_2000")?;
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    let cbx_path = dir.join("all_vault.cbx");

    let src_history = open_test_history(&src_dir)?;
    let src_vault = VaultService::new(
        VaultStore::new(src_dir.join("vault.db")),
        Arc::new(TestSecretStore),
    );
    src_vault.init_with_passphrase(b"pass-2026", false)?;

    const TOTAL_VAULT: usize = 2_005;
    for i in 0..TOTAL_VAULT {
        src_vault.create_entry(&VaultEntryDraft::basic(
            format!("Site-{i:04}"),
            format!("user-{i:04}@example.com"),
            format!("pw-{i:04}"),
            "",
            false,
        ))?;
    }

    let export_stats = CbxArchive::export_to_path(
        &cbx_path,
        &src_history,
        Some(&src_vault),
        Some(b"vault-bulk-pass-2026"),
    )?;
    assert!(export_stats.encrypted);
    assert!(!export_stats.vault_skipped_unencrypted);
    assert_eq!(export_stats.vault_exported, TOTAL_VAULT);

    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(
            !name.ends_with(".tmp"),
            "unexpected leftover temp archive file: {name}"
        );
    }

    let dst_history = open_test_history(&dst_dir)?;
    let dst_vault = VaultService::new(
        VaultStore::new(dst_dir.join("vault.db")),
        Arc::new(TestSecretStore),
    );
    dst_vault.init_with_passphrase(b"pass-2026", false)?;

    let import_stats = CbxArchive::import_from_path(
        &cbx_path,
        &dst_history,
        Some(&dst_vault),
        Some(b"vault-bulk-pass-2026"),
    )?;
    assert_eq!(import_stats.vault_imported, TOTAL_VAULT);
    assert_eq!(dst_vault.export_all_entries()?.len(), TOTAL_VAULT);

    // Second import must deduplicate all 2005 entries cleanly.
    let second = CbxArchive::import_from_path(
        &cbx_path,
        &dst_history,
        Some(&dst_vault),
        Some(b"vault-bulk-pass-2026"),
    )?;
    assert_eq!(second.vault_imported, 0);

    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn cbx_archive_roundtrips_portable_config_strips_machine_fields_and_is_fault_tolerant()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = temp_archive_dir("portable_config")?;
    let src_history = open_test_history(&dir.join("src"))?;
    let dst_history = open_test_history(&dir.join("dst"))?;

    let mut cfg = AppConfig::default();
    cfg.portable.locale = cbx_domain::Locale::EnUs;
    cfg.portable.ui_scale_percent = 125;
    cfg.portable.mask_sensitive_preview = false;
    cfg.window.remembered_window_origin = Some((1920, 420));
    cfg.window.remembered_window_height = Some(680.0);
    cfg.window.remembered_slim_width = Some(380.0);
    cfg.window.remembered_dual_width = Some(860.0);
    cfg.window.hover_image_zoom_steps = 3;
    cfg.window.hover_text_zoom_steps = -1;
    cfg.local.ignored_update_version = Some("9.9.9".to_owned());

    // 1. Encrypted archive bundles PortablePreferences only and restores them cleanly.
    let enc_path = dir.join("with_config_enc.cbx");
    let exp = CbxArchive::export_to_path_with_config(
        &enc_path,
        &src_history,
        None,
        Some(&cfg),
        Some(b"cfg-pass-2026"),
    )?;
    assert!(exp.config_exported);
    assert!(exp.encrypted);

    let (imp, restored_opt) = CbxArchive::import_from_path_with_config(
        &enc_path,
        &dst_history,
        None,
        Some(b"cfg-pass-2026"),
    )?;
    assert!(imp.config_imported);
    let restored = restored_opt.ok_or("expected restored PortablePreferences")?;
    assert_eq!(restored.locale, cbx_domain::Locale::EnUs);
    assert_eq!(restored.ui_scale_percent, 125);
    assert!(!restored.mask_sensitive_preview);

    // 2. Legacy archive without `includes_config` or `app_config` stays compatible.
    let legacy_path = dir.join("legacy.cbx");
    let legacy_manifest = br#"{"format_version":1,"created_at_ms":1,"encrypted":false,"history_count":0,"group_count":0,"vault_count":0,"salt_hex":null,"nonce_hex":null}"#;
    let legacy_payload = br#"{"groups":[],"history_items":[],"vault_entries":[],"blobs_raw":{}}"#;
    write_test_zip(
        &legacy_path,
        &[
            ("manifest.json", legacy_manifest),
            ("payload.json", legacy_payload),
        ],
    )?;
    let (legacy_stats, legacy_cfg) =
        CbxArchive::import_from_path_with_config(&legacy_path, &dst_history, None, None)?;
    assert!(!legacy_stats.config_imported);
    assert!(legacy_cfg.is_none());

    // 3. Partially corrupt `app_config` degrades gracefully without failing import.
    let partial_corrupt_path = dir.join("partial_corrupt_cfg.cbx");
    let partial_payload = serde_json::to_vec(&serde_json::json!({
        "groups": [],
        "history_items": [],
        "vault_entries": [],
        "blobs_raw": {},
        "app_config": {
            "locale": "en-US",
            "mask_sensitive_preview": false,
            "ui_scale_percent": "not-a-number",
            "theme_mode": "unknown_future_variant",
            "remembered_window_origin": [100, 200],
            "ignored_update_version": "1.2.3"
        }
    }))?;
    write_test_zip(
        &partial_corrupt_path,
        &[
            ("manifest.json", legacy_manifest),
            ("payload.json", &partial_payload),
        ],
    )?;
    let (partial_stats, partial_cfg_opt) =
        CbxArchive::import_from_path_with_config(&partial_corrupt_path, &dst_history, None, None)?;
    assert!(partial_stats.config_imported);
    let partial_cfg = partial_cfg_opt.ok_or("expected partial restored preferences")?;
    assert_eq!(partial_cfg.locale, cbx_domain::Locale::EnUs);
    assert!(!partial_cfg.mask_sensitive_preview);
    assert_eq!(partial_cfg.ui_scale_percent, AppConfig::UI_SCALE_DEFAULT);

    // 4. Completely malformed non-object `app_config` is ignored without failing import.
    let non_obj_path = dir.join("non_object_cfg.cbx");
    let non_obj_payload = serde_json::to_vec(&serde_json::json!({
        "groups": [],
        "history_items": [],
        "vault_entries": [],
        "blobs_raw": {},
        "app_config": 12345
    }))?;
    write_test_zip(
        &non_obj_path,
        &[
            ("manifest.json", legacy_manifest),
            ("payload.json", &non_obj_payload),
        ],
    )?;
    let (non_obj_stats, non_obj_cfg) =
        CbxArchive::import_from_path_with_config(&non_obj_path, &dst_history, None, None)?;
    assert!(!non_obj_stats.config_imported);
    assert!(non_obj_cfg.is_none());

    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn cross_os_archive_config_merge_preserves_local_hotkeys_and_allows_same_os_custom_hotkeys()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = temp_archive_dir("cross_os_hotkeys")?;
    let src_history = open_test_history(&dir.join("src"))?;
    let dst_history = open_test_history(&dir.join("dst"))?;

    // 1. Archive exported on macOS (`Cmd+Shift+V`) imported onto Windows preserves Windows hotkeys.
    let mut mac_cfg = AppConfig::default_for_os(OsKind::MacOs);
    mac_cfg.portable.locale = cbx_domain::Locale::EnUs;
    mac_cfg.portable.ui_scale_percent = 120;
    mac_cfg.portable.compact_hotkey = "Cmd+\\".to_owned();
    mac_cfg.portable.pause_hotkey = "Cmd+Opt+P".to_owned();
    mac_cfg.portable.favorites_hotkey = "Cmd+`".to_owned();

    let mac_cbx = dir.join("from_macos.cbx");
    CbxArchive::export_to_path_with_config_for_os(
        &mac_cbx,
        &src_history,
        None,
        Some(&mac_cfg),
        None,
        OsKind::MacOs,
    )?;
    let (mac_stats, mac_imported_opt) =
        CbxArchive::import_from_path_with_config(&mac_cbx, &dst_history, None, None)?;
    assert_eq!(mac_stats.source_os, Some(OsKind::MacOs));
    let mac_imported = mac_imported_opt.ok_or("expected imported preferences")?;

    let mut win_local = AppConfig::default_for_os(OsKind::Windows);
    win_local.window.remembered_window_origin = Some((300, 180));
    win_local.local.ignored_update_version = Some("0.7.4".to_owned());

    let merged_on_win = merge_imported_preferences_for_os(
        &win_local,
        mac_imported.clone(),
        mac_stats.source_os,
        OsKind::Windows,
    );
    assert_eq!(merged_on_win.portable.locale, cbx_domain::Locale::EnUs);
    assert_eq!(merged_on_win.portable.ui_scale_percent, 120);
    assert_eq!(merged_on_win.portable.toggle_hotkey, "Alt+V");
    assert_eq!(merged_on_win.portable.favorites_hotkey, "Alt+`");
    assert_eq!(merged_on_win.portable.compact_hotkey, "Ctrl+\\");
    assert_eq!(merged_on_win.portable.pause_hotkey, "Ctrl+Alt+P");
    assert_eq!(
        merged_on_win.window.remembered_window_origin,
        Some((300, 180))
    );
    assert_eq!(
        merged_on_win.local.ignored_update_version.as_deref(),
        Some("0.7.4")
    );

    // 2. Same-OS import (macOS -> macOS) applies customized macOS hotkeys cleanly.
    let mac_local = AppConfig::default_for_os(OsKind::MacOs);
    let merged_same_mac = merge_imported_preferences_for_os(
        &mac_local,
        mac_imported,
        mac_stats.source_os,
        OsKind::MacOs,
    );
    assert_eq!(merged_same_mac.portable.toggle_hotkey, "Cmd+Shift+V");
    assert_eq!(merged_same_mac.portable.favorites_hotkey, "Cmd+`");
    assert_eq!(merged_same_mac.portable.compact_hotkey, "Cmd+\\");
    assert_eq!(merged_same_mac.portable.pause_hotkey, "Cmd+Opt+P");

    // 3. Legacy archive without `source_os` carrying Windows `Alt+V` or `Win+V` imported onto macOS
    //    preserves local macOS `Cmd+Shift+V`; legacy `Cmd+Shift+V` imported onto Linux preserves `Alt+V`.
    let mut legacy_win_prefs = PortablePreferences::default_for_os(OsKind::Windows);
    legacy_win_prefs.pause_hotkey = "Win+Alt+P".to_owned();
    let merged_legacy_on_mac =
        merge_imported_preferences_for_os(&mac_local, legacy_win_prefs, None, OsKind::MacOs);
    assert_eq!(merged_legacy_on_mac.portable.toggle_hotkey, "Cmd+Shift+V");
    assert_eq!(merged_legacy_on_mac.portable.favorites_hotkey, "Alt+`");
    assert_eq!(merged_legacy_on_mac.portable.pause_hotkey, "Ctrl+Alt+P");

    let linux_local = AppConfig::default_for_os(OsKind::Linux);
    let merged_legacy_mac_on_linux =
        merge_imported_preferences_for_os(&linux_local, mac_cfg.portable, None, OsKind::Linux);
    assert_eq!(merged_legacy_mac_on_linux.portable.toggle_hotkey, "Alt+V");
    assert_eq!(
        merged_legacy_mac_on_linux.portable.favorites_hotkey,
        "Alt+`"
    );
    assert_eq!(
        merged_legacy_mac_on_linux.portable.compact_hotkey,
        "Ctrl+\\"
    );
    assert_eq!(
        merged_legacy_mac_on_linux.portable.pause_hotkey,
        "Ctrl+Alt+P"
    );

    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn counterexample_encrypted_export_reports_locked_vault_and_fails_closed_on_vault_read_error()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = temp_archive_dir("vault_export_safety")?;
    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir)?;
    let history = open_test_history(&src_dir)?;
    let vault_path = src_dir.join("vault.db");
    let vault = VaultService::new(
        VaultStore::new(vault_path.clone()),
        Arc::new(TestSecretStore),
    );
    vault.init_with_passphrase(b"vault-master-2026", false)?;
    vault.create_entry(&VaultEntryDraft {
        title: "GitHub".to_owned(),
        username: "dev@example.com".to_owned(),
        password: "secret-password-value".to_owned(),
        login_url: "https://github.com/login".to_owned(),
        category: cbx_domain::VaultCategory::Work,
        totp_secret: String::new(),
        note: String::new(),
        auto_submit: false,
    })?;

    // 1. When vault exists and is locked, encrypted export explicitly marks `vault_skipped_locked`.
    vault.lock();
    let locked_cbx = dir.join("locked.cbx");
    let locked_stats = CbxArchive::export_to_path(
        &locked_cbx,
        &history,
        Some(&vault),
        Some(b"archive-pass-2026"),
    )?;
    assert_eq!(locked_stats.vault_exported, 0);
    assert!(locked_stats.vault_skipped_locked);
    assert!(!locked_stats.vault_skipped_unencrypted);

    // 2. When vault is unlocked but its database file is unreadable/corrupted, export must fail
    //    closed rather than silently emitting a 0-account archive.
    vault.unlock_with_passphrase(b"vault-master-2026", false)?;
    fs::write(&vault_path, b"not-a-valid-sqlite-database-header")?;
    let corrupt_cbx = dir.join("corrupt.cbx");
    let err = CbxArchive::export_to_path(
        &corrupt_cbx,
        &history,
        Some(&vault),
        Some(b"archive-pass-2026"),
    );
    assert!(
        err.is_err(),
        "unlocked vault read error must fail closed instead of exporting 0 accounts"
    );
    assert!(!corrupt_cbx.exists());

    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn counterexample_vault_restore_preserves_distinct_sites_with_same_title_and_username()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = temp_archive_dir("vault_distinct_sites")?;
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    fs::create_dir_all(&src_dir)?;
    fs::create_dir_all(&dst_dir)?;

    let src_history = open_test_history(&src_dir)?;
    let src_vault = VaultService::new(
        VaultStore::new(src_dir.join("vault.db")),
        Arc::new(TestSecretStore),
    );
    src_vault.init_with_passphrase(b"vault-master-2026", false)?;
    src_vault.create_entry(&VaultEntryDraft {
        title: "Admin Portal".to_owned(),
        username: "admin@example.com".to_owned(),
        password: "prod-password-1".to_owned(),
        login_url: "https://prod.example.com/login".to_owned(),
        category: cbx_domain::VaultCategory::Server,
        totp_secret: String::new(),
        note: "prod".to_owned(),
        auto_submit: false,
    })?;
    src_vault.create_entry(&VaultEntryDraft {
        title: "Admin Portal".to_owned(),
        username: "admin@example.com".to_owned(),
        password: "staging-password-2".to_owned(),
        login_url: "https://staging.example.com/login".to_owned(),
        category: cbx_domain::VaultCategory::Server,
        totp_secret: String::new(),
        note: "staging".to_owned(),
        auto_submit: false,
    })?;

    let cbx_path = dir.join("vault_sites.cbx");
    let export_stats = CbxArchive::export_to_path(
        &cbx_path,
        &src_history,
        Some(&src_vault),
        Some(b"archive-pass-2026"),
    )?;
    assert_eq!(export_stats.vault_exported, 2);

    let dst_history = open_test_history(&dst_dir)?;
    let dst_vault = VaultService::new(
        VaultStore::new(dst_dir.join("vault.db")),
        Arc::new(TestSecretStore),
    );
    dst_vault.init_with_passphrase(b"vault-master-2026", false)?;

    let import_stats = CbxArchive::import_from_path(
        &cbx_path,
        &dst_history,
        Some(&dst_vault),
        Some(b"archive-pass-2026"),
    )?;
    assert_eq!(import_stats.vault_imported, 2);
    assert_eq!(import_stats.vault_skipped_duplicates, 0);
    let restored = dst_vault.export_all_entries()?;
    assert_eq!(restored.len(), 2);
    let urls: HashSet<String> = restored.iter().map(|e| e.login_url.clone()).collect();
    assert!(urls.contains("https://prod.example.com/login"));
    assert!(urls.contains("https://staging.example.com/login"));

    // Re-importing the exact same archive into the populated vault must skip both duplicates
    // and report them accurately via `vault_skipped_duplicates`.
    let repeat_stats = CbxArchive::import_from_path(
        &cbx_path,
        &dst_history,
        Some(&dst_vault),
        Some(b"archive-pass-2026"),
    )?;
    assert_eq!(repeat_stats.vault_imported, 0);
    assert_eq!(repeat_stats.vault_skipped_duplicates, 2);
    assert_eq!(dst_vault.export_all_entries()?.len(), 2);

    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn counterexample_import_missing_blob_leaves_zero_orphan_groups()
-> Result<(), Box<dyn std::error::Error>> {
    use std::io::Read;

    let dir = temp_archive_dir("missing_blob_no_groups")?;
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    fs::create_dir_all(&src_dir)?;
    fs::create_dir_all(&dst_dir)?;

    let src_history = open_test_history(&src_dir)?;
    let gid = src_history
        .taxonomy()
        .create_group("ArchiveOnlyGroup", 1_700_000_000_000)?;
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-image-payload-for-missing-blob-test";
    let blob_hash = src_history.blobs().put_bytes(png_bytes)?;
    let rec = NewClipRecord {
        content_hash: sha256_hex(png_bytes),
        kind: cbx_domain::ClipKind::Image,
        subtype: cbx_domain::SmartSubtype::Plain,
        detected_lang: None,
        preview_text: "Screenshot".to_owned(),
        search_text: String::new(),
        pinyin_index: String::new(),
        thumb_ref: Some(blob_hash.clone()),
        meta_json: r#"{"width":32,"height":32}"#.to_owned(),
        source_app_name: Some("TestApp".to_owned()),
        source_app_id: None,
        byte_size: png_bytes.len() as u64,
        timestamp_ms: 1_700_000_001_000,
        formats: vec![cbx_domain::NewFormatRecord {
            tier: cbx_domain::FormatTier::Canonical,
            os_kind: None,
            format_name: cbx_domain::CANONICAL_MIME_IMAGE_PNG.to_owned(),
            inline_data: None,
            blob_hash: Some(blob_hash),
            byte_size: png_bytes.len() as u64,
        }],
    };
    let clip_id = src_history.clips().upsert_item(&rec)?;
    src_history.taxonomy().assign_group(clip_id, Some(gid))?;

    let valid_cbx = dir.join("valid.cbx");
    let export_stats = CbxArchive::export_to_path(&valid_cbx, &src_history, None, None)?;
    assert_eq!(export_stats.groups_exported, 1);
    assert_eq!(export_stats.blobs_exported, 1);

    // Strip all `blobs/*` entries from the archive while keeping `manifest.json` and `payload.json`.
    let truncated_cbx = dir.join("missing_blob.cbx");
    {
        let mut src_zip = ZipArchive::new(File::open(&valid_cbx)?)?;
        let mut dst_zip = ZipWriter::new(File::create(&truncated_cbx)?);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for idx in 0..src_zip.len() {
            let mut entry = src_zip.by_index(idx)?;
            let name = entry.name().to_owned();
            if name.starts_with("blobs/") {
                continue;
            }
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            dst_zip.start_file(&name, opts)?;
            dst_zip.write_all(&buf)?;
        }
        dst_zip.finish()?;
    }

    let dst_history = open_test_history(&dst_dir)?;
    let err = CbxArchive::import_from_path(&truncated_cbx, &dst_history, None, None);
    assert!(
        err.is_err(),
        "archive missing a listed blob entry must fail import"
    );
    drop(dst_history);

    // Reopen the target database and confirm zero groups were persisted before the error.
    let reopened = open_test_history(&dst_dir)?;
    assert!(
        reopened.taxonomy().list_groups()?.is_empty(),
        "failed .cbx import must not leave orphaned groups behind in SQLite"
    );

    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn counterexample_import_clears_dangling_thumb_and_format_blob_refs_absent_from_archive_and_cas()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = temp_archive_dir("dangling_refs")?;
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    fs::create_dir_all(&src_dir)?;
    fs::create_dir_all(&dst_dir)?;

    let src_history = open_test_history(&src_dir)?;
    let missing_thumb = "a".repeat(64);
    let missing_format = "b".repeat(64);
    let rec = NewClipRecord {
        content_hash: sha256_hex(b"dangling-ref-clip"),
        kind: cbx_domain::ClipKind::Text,
        subtype: cbx_domain::SmartSubtype::Plain,
        detected_lang: None,
        preview_text: "dangling".to_owned(),
        search_text: "dangling".to_owned(),
        pinyin_index: String::new(),
        thumb_ref: Some(missing_thumb.clone()),
        meta_json: "{}".to_owned(),
        source_app_name: None,
        source_app_id: None,
        byte_size: 8,
        timestamp_ms: 1_700_000_002_000,
        formats: vec![cbx_domain::NewFormatRecord {
            tier: cbx_domain::FormatTier::Canonical,
            os_kind: None,
            format_name: "application/x-custom-blob".to_owned(),
            inline_data: None,
            blob_hash: Some(missing_format.clone()),
            byte_size: 8,
        }],
    };
    let _src_id = src_history.clips().upsert_item(&rec)?;

    let cbx_path = dir.join("dangling.cbx");
    let export_stats = CbxArchive::export_to_path(&cbx_path, &src_history, None, None)?;
    assert_eq!(export_stats.history_exported, 1);
    assert_eq!(
        export_stats.blobs_exported, 0,
        "absent blobs must not be exported"
    );

    let dst_history = open_test_history(&dst_dir)?;
    let (stats, _) = CbxArchive::import_from_path_with_config(&cbx_path, &dst_history, None, None)?;
    assert_eq!(stats.history_imported, 1);
    assert_eq!(
        stats.dangling_blob_refs_cleared, 2,
        "both the missing thumbnail and the missing format blob reference must be cleared and counted"
    );
    let imported =
        dst_history
            .clips()
            .query_summary_rows_only(cbx_domain::FilterTab::All, None, false, 10)?;
    assert_eq!(imported.len(), 1);
    assert_eq!(
        imported[0].thumb_ref, None,
        "imported clip must not retain a dangling thumbnail hash"
    );
    let full = dst_history.clips().get_item(imported[0].id)?;
    assert!(
        full.formats.iter().all(|fmt| fmt.blob_hash.is_none()),
        "imported formats must not retain dangling blob hashes: {:?}",
        full.formats
    );

    // Control: an item whose blob is present in the archive keeps a resolvable reference.
    let src_ok = open_test_history(&dir.join("src_ok"))?;
    let payload = b"present-blob-bytes".to_vec();
    let real_hash = src_ok.blobs().put_bytes(&payload)?;
    let ok_rec = NewClipRecord {
        content_hash: sha256_hex(b"present-ref-clip"),
        kind: cbx_domain::ClipKind::Text,
        subtype: cbx_domain::SmartSubtype::Plain,
        detected_lang: None,
        preview_text: "present".to_owned(),
        search_text: "present".to_owned(),
        pinyin_index: String::new(),
        thumb_ref: Some(real_hash.clone()),
        meta_json: "{}".to_owned(),
        source_app_name: None,
        source_app_id: None,
        byte_size: payload.len() as u64,
        timestamp_ms: 1_700_000_003_000,
        formats: vec![cbx_domain::NewFormatRecord::canonical_blob(
            cbx_domain::CANONICAL_MIME_TEXT_PLAIN,
            real_hash.clone(),
            payload.len() as u64,
        )],
    };
    let _ = src_ok.clips().upsert_item(&ok_rec)?;
    let ok_cbx = dir.join("present.cbx");
    let _ = CbxArchive::export_to_path(&ok_cbx, &src_ok, None, None)?;
    let dst_ok = open_test_history(&dir.join("dst_ok"))?;
    let (ok_stats, _) = CbxArchive::import_from_path_with_config(&ok_cbx, &dst_ok, None, None)?;
    assert_eq!(ok_stats.history_imported, 1);
    assert_eq!(ok_stats.dangling_blob_refs_cleared, 0);
    let ok_rows =
        dst_ok
            .clips()
            .query_summary_rows_only(cbx_domain::FilterTab::All, None, false, 10)?;
    assert_eq!(ok_rows.len(), 1);
    assert_eq!(ok_rows[0].thumb_ref.as_deref(), Some(real_hash.as_str()));
    let ok_full = dst_ok.clips().get_item(ok_rows[0].id)?;
    assert!(ok_full.formats.iter().any(|fmt| fmt.blob_hash.is_some()));

    let _ = fs::remove_dir_all(dir);
    Ok(())
}
