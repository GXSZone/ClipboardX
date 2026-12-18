//! Offline `.cbx` migration packager supporting plaintext ZIP export or
//! `Argon2id` + `XChaCha20-Poly1305` authenticated full-bundle encryption,
//! bounded ZIP-bomb protection, and fault-tolerant portable configuration merging.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use argon2::{Algorithm, Argon2, Params, Version};
use cbx_model::{
    AppConfig, ArchiveError, CANONICAL_MIME_IMAGE_PNG, CANONICAL_MIME_TEXT_HTML,
    CANONICAL_MIME_TEXT_PLAIN, CANONICAL_MIME_TEXT_RTF, CANONICAL_MIME_URI_LIST, ClipItem,
    ClipKind, ClipboardXError, FormatTier, Group, GroupId, OsKind, PortablePreferences, VaultEntry,
    VaultEntryDraft,
};
use cbx_storage::{
    HistoryStore, ImportClipOptions, NewClipRecord, NewFormatRecord, rename_replacing_with_retry,
    unique_temp_path,
};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::Rng;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::pinyin_index::build_pinyin_index;
use crate::record_builder::stage_canonical_bytes;
use crate::text_hygiene::{
    SEARCH_TEXT_INDEX_LIMIT_BYTES, sanitize_preview_text, truncate_utf8_bytes,
};
use crate::vault_service::VaultService;

const ARCHIVE_AAD_V1: &[u8] = b"clipboardx.cbx.archive.v1";
const ARCHIVE_AAD_V2_PREFIX: &[u8] = b"clipboardx.cbx.archive.v2";
const ARCHIVE_FORMAT_VERSION_V1: u8 = 1;
const ARCHIVE_FORMAT_VERSION_V2: u8 = 2;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const KEY_LEN: usize = 32;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_PAYLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// Summary counts returned after exporting a `.cbx` migration package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CbxExportStats {
    pub history_exported: usize,
    pub groups_exported: usize,
    pub vault_exported: usize,
    pub vault_skipped_unencrypted: bool,
    pub blobs_exported: usize,
    pub encrypted: bool,
    pub config_exported: bool,
}

/// Summary counts returned after importing a `.cbx` migration package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CbxImportStats {
    pub history_imported: usize,
    pub history_skipped_duplicates: usize,
    pub groups_created: usize,
    pub vault_imported: usize,
    pub encrypted: bool,
    pub config_imported: bool,
    pub source_os: Option<OsKind>,
}

/// Merges imported [`PortablePreferences`] restored from a `.cbx` archive onto `local` while
/// preserving [`cbx_model::LocalMachineConfig`], [`cbx_model::WindowGeometryState`], already
/// enabled privacy protections, and OS-incompatible global hotkeys.
pub fn merge_imported_preferences_for_os(
    local: &AppConfig,
    mut imported: PortablePreferences,
    archive_source_os: Option<OsKind>,
    local_os: OsKind,
) -> AppConfig {
    // Never allow an imported archive to silently weaken locally enabled privacy guards.
    imported.ignore_confidential_clipboard |= local.portable.ignore_confidential_clipboard;
    imported.filter_sensitive_secrets |= local.portable.filter_sensitive_secrets;
    imported.ignore_private_browsing |= local.portable.ignore_private_browsing;
    imported.hide_from_screen_capture |= local.portable.hide_from_screen_capture;

    let is_cross_os = matches!(archive_source_os, Some(src) if src != local_os);
    if is_cross_os {
        imported.toggle_hotkey = local.portable.toggle_hotkey.clone();
        imported.compact_hotkey = local.portable.compact_hotkey.clone();
        imported.pause_hotkey = local.portable.pause_hotkey.clone();
        imported.queue_paste_hotkey = local.portable.queue_paste_hotkey.clone();
    } else {
        if !is_hotkey_compatible_with_os(&imported.toggle_hotkey, local_os, true) {
            imported.toggle_hotkey = local.portable.toggle_hotkey.clone();
        }
        if !is_hotkey_compatible_with_os(&imported.compact_hotkey, local_os, false) {
            imported.compact_hotkey = local.portable.compact_hotkey.clone();
        }
        if !is_hotkey_compatible_with_os(&imported.pause_hotkey, local_os, false) {
            imported.pause_hotkey = local.portable.pause_hotkey.clone();
        }
        if !is_hotkey_compatible_with_os(&imported.queue_paste_hotkey, local_os, false) {
            imported.queue_paste_hotkey = local.portable.queue_paste_hotkey.clone();
        }
    }

    AppConfig {
        local: local.local.clone(),
        portable: imported,
        window: local.window.clone(),
    }
}

fn is_hotkey_compatible_with_os(hotkey: &str, local_os: OsKind, is_toggle_slot: bool) -> bool {
    let trimmed = hotkey.trim();
    if trimmed.is_empty() {
        return false;
    }

    let tokens: Vec<String> = trimmed
        .split('+')
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    if tokens.is_empty() {
        return false;
    }

    match local_os {
        OsKind::MacOs => {
            if tokens
                .iter()
                .any(|t| matches!(t.as_str(), "win" | "windows" | "super" | "meta"))
            {
                return false;
            }
            // Legacy archives without `source_os` exported from Windows/Linux carry default `Alt+V`,
            // which produces a dead/special character (`√`) on macOS instead of invoking the panel.
            if is_toggle_slot && tokens.as_slice() == ["alt", "v"] {
                return false;
            }
            true
        }
        OsKind::Windows | OsKind::Linux => !tokens
            .iter()
            .any(|t| matches!(t.as_str(), "cmd" | "command" | "opt" | "option")),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CbxManifest {
    format_version: u8,
    created_at_ms: i64,
    encrypted: bool,
    history_count: usize,
    group_count: usize,
    vault_count: usize,
    #[serde(default)]
    includes_config: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_os: Option<String>,
    salt_hex: Option<String>,
    nonce_hex: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CbxArchiveFormat {
    tier: FormatTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    os_kind: Option<OsKind>,
    format_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inline_data: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blob_hash: Option<String>,
    byte_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CbxArchivedClipItem {
    #[serde(flatten)]
    item: ClipItem,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    stored_formats: Vec<CbxArchiveFormat>,
    /// Legacy v1 fallback fields accepted on import only.
    #[serde(default, skip_serializing)]
    payload_inline: Option<String>,
    #[serde(default, skip_serializing)]
    blob_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CbxBundle {
    groups: Vec<Group>,
    history_items: Vec<CbxArchivedClipItem>,
    vault_entries: Vec<VaultEntry>,
    blobs_raw: BTreeMap<String, Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_config: Option<serde_json::Value>,
}

/// Offline `.cbx` migration packager supporting plaintext ZIP export or
/// `Argon2id + XChaCha20-Poly1305` authenticated full-bundle encryption.
pub struct CbxArchive;

impl CbxArchive {
    /// Exports history, groups, decrypted blobs (re-sealed cleanly), and optional unlocked vault entries.
    pub fn export_to_path(
        output_path: &Path,
        history: &HistoryStore,
        vault: Option<&VaultService>,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxExportStats, ClipboardXError> {
        Self::export_to_path_with_config(output_path, history, vault, None, passphrase)
    }

    /// Exports history, groups, decrypted blobs, optional unlocked vault entries, and optional
    /// portable non-sensitive [`AppConfig`] preferences (with machine-local window coordinates
    /// and `ignored_update_version` stripped).
    pub fn export_to_path_with_config(
        output_path: &Path,
        history: &HistoryStore,
        vault: Option<&VaultService>,
        config: Option<&AppConfig>,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxExportStats, ClipboardXError> {
        Self::export_to_path_with_config_for_os(
            output_path,
            history,
            vault,
            config,
            passphrase,
            OsKind::from_std_env(),
        )
    }

    /// Exports an archive tagged with an explicit `source_os` identifier in `manifest.json`.
    pub fn export_to_path_with_config_for_os(
        output_path: &Path,
        history: &HistoryStore,
        vault: Option<&VaultService>,
        config: Option<&AppConfig>,
        passphrase: Option<&[u8]>,
        source_os: OsKind,
    ) -> Result<CbxExportStats, ClipboardXError> {
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| ArchiveError::Io(format!("create backup dir failed: {err}")))?;
        }

        let groups = history.taxonomy().list_groups()?;
        let exported_pairs = history.clips().export_all_items_with_formats()?;

        let mut blobs_raw = BTreeMap::new();
        let mut history_items = Vec::with_capacity(exported_pairs.len());
        for (item, formats) in exported_pairs {
            if let Some(thumb_hash) = item.summary.thumb_ref.as_deref()
                && !blobs_raw.contains_key(thumb_hash)
                && let Ok(bytes) = history.blobs().get_bytes(thumb_hash)
            {
                blobs_raw.insert(thumb_hash.to_owned(), bytes);
            }
            let mut stored_formats = Vec::with_capacity(formats.len());
            for fmt in formats {
                if let Some(hash) = fmt.blob_hash.as_deref()
                    && !blobs_raw.contains_key(hash)
                    && let Ok(bytes) = history.blobs().get_bytes(hash)
                {
                    blobs_raw.insert(hash.to_owned(), bytes);
                }
                stored_formats.push(CbxArchiveFormat {
                    tier: fmt.tier,
                    os_kind: fmt.os_kind,
                    format_name: fmt.format_name,
                    inline_data: fmt.inline_data,
                    blob_hash: fmt.blob_hash,
                    byte_size: fmt.byte_size,
                });
            }
            history_items.push(CbxArchivedClipItem {
                item,
                stored_formats,
                payload_inline: None,
                blob_ref: None,
            });
        }

        let (vault_entries, vault_skipped_unencrypted) = if let Some(v) = vault {
            if passphrase.is_some() {
                (v.export_all_entries().unwrap_or_default(), false)
            } else {
                let has_entries = !v.export_all_entries().unwrap_or_default().is_empty();
                (Vec::new(), has_entries)
            }
        } else {
            (Vec::new(), false)
        };

        let app_config = match config {
            Some(cfg) => Some(serde_json::to_value(&cfg.portable).map_err(|err| {
                ArchiveError::InvalidFormat(format!("serialize portable preferences failed: {err}"))
            })?),
            None => None,
        };
        let config_exported = app_config.is_some();

        let bundle = CbxBundle {
            groups,
            history_items,
            vault_entries,
            blobs_raw,
            app_config,
        };

        let stats = CbxExportStats {
            history_exported: bundle.history_items.len(),
            groups_exported: bundle.groups.len(),
            vault_exported: bundle.vault_entries.len(),
            vault_skipped_unencrypted,
            blobs_exported: bundle.blobs_raw.len(),
            encrypted: passphrase.is_some(),
            config_exported,
        };

        let bundle_json = Zeroizing::new(serde_json::to_vec(&bundle).map_err(|err| {
            ArchiveError::InvalidFormat(format!("serialize bundle failed: {err}"))
        })?);

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        let (manifest, encrypted_payload) = if let Some(pass) = passphrase {
            if pass.len() < 4 {
                return Err(ArchiveError::InvalidFormat(
                    "archive passphrase must be at least 4 bytes".to_owned(),
                )
                .into());
            }
            let mut salt = [0u8; SALT_LEN];
            rand::rng().fill_bytes(&mut salt);
            let mut nonce_bytes = [0u8; NONCE_LEN];
            rand::rng().fill_bytes(&mut nonce_bytes);

            let m = CbxManifest {
                format_version: ARCHIVE_FORMAT_VERSION_V2,
                created_at_ms: now_ms,
                encrypted: true,
                history_count: stats.history_exported,
                group_count: stats.groups_exported,
                vault_count: stats.vault_exported,
                includes_config: config_exported,
                source_os: Some(source_os.as_code().to_owned()),
                salt_hex: Some(hex::encode(salt)),
                nonce_hex: Some(hex::encode(nonce_bytes)),
            };
            let aad = build_archive_v2_aad(&m);
            let key = derive_archive_key(pass, &salt)?;
            let cipher = XChaCha20Poly1305::new((&*key).into());
            let ciphertext = cipher
                .encrypt(
                    &XNonce::from(nonce_bytes),
                    Payload {
                        msg: &bundle_json,
                        aad: &aad,
                    },
                )
                .map_err(|err| {
                    ArchiveError::InvalidFormat(format!("encrypt archive failed: {err}"))
                })?;

            (m, Some(ciphertext))
        } else {
            let m = CbxManifest {
                format_version: ARCHIVE_FORMAT_VERSION_V2,
                created_at_ms: now_ms,
                encrypted: false,
                history_count: stats.history_exported,
                group_count: stats.groups_exported,
                vault_count: stats.vault_exported,
                includes_config: config_exported,
                source_os: Some(source_os.as_code().to_owned()),
                salt_hex: None,
                nonce_hex: None,
            };
            (m, None)
        };

        let tmp_path = unique_temp_path(output_path, "archive.cbx");
        let write_res = (|| -> Result<(), ArchiveError> {
            let file = File::create(&tmp_path)
                .map_err(|err| ArchiveError::Io(format!("create cbx archive failed: {err}")))?;
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

            let manifest_bytes = serde_json::to_vec_pretty(&manifest)
                .map_err(|err| ArchiveError::InvalidFormat(format!("serialize manifest: {err}")))?;
            zip.start_file("manifest.json", opts)
                .map_err(|err| ArchiveError::Io(format!("zip manifest start: {err}")))?;
            zip.write_all(&manifest_bytes)
                .map_err(|err| ArchiveError::Io(format!("zip manifest write: {err}")))?;

            if let Some(cipher_bytes) = encrypted_payload {
                zip.start_file("payload.enc", opts)
                    .map_err(|err| ArchiveError::Io(format!("zip payload start: {err}")))?;
                zip.write_all(&cipher_bytes)
                    .map_err(|err| ArchiveError::Io(format!("zip payload write: {err}")))?;
            } else {
                zip.start_file("payload.json", opts)
                    .map_err(|err| ArchiveError::Io(format!("zip payload start: {err}")))?;
                zip.write_all(&bundle_json)
                    .map_err(|err| ArchiveError::Io(format!("zip payload write: {err}")))?;
            }

            let file = zip
                .finish()
                .map_err(|err| ArchiveError::Io(format!("zip finalize failed: {err}")))?;
            file.sync_all()
                .map_err(|err| ArchiveError::Io(format!("sync cbx archive failed: {err}")))?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }

        if let Err(err) = rename_replacing_with_retry(&tmp_path, output_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(ArchiveError::Io(format!("commit cbx file failed: {err}")).into());
        }

        Ok(stats)
    }

    /// Imports an archive package idempotently into `history` (and optionally an unlocked `vault`).
    pub fn import_from_path(
        input_path: &Path,
        history: &HistoryStore,
        vault: Option<&VaultService>,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxImportStats, ClipboardXError> {
        let (stats, _restored_config) =
            Self::import_from_path_with_config(input_path, history, vault, passphrase)?;
        Ok(stats)
    }

    /// Imports an archive package idempotently into `history` (and optionally an unlocked `vault`),
    /// also returning any bundled [`PortablePreferences`] parsed with fault tolerance.
    /// Legacy `.cbx` archives without an embedded `app_config` cleanly return `Ok((stats, None))`.
    pub fn import_from_path_with_config(
        input_path: &Path,
        history: &HistoryStore,
        vault: Option<&VaultService>,
        passphrase: Option<&[u8]>,
    ) -> Result<(CbxImportStats, Option<PortablePreferences>), ClipboardXError> {
        Self::import_from_path_with_limits(
            input_path,
            history,
            vault,
            passphrase,
            MAX_MANIFEST_BYTES,
            MAX_PAYLOAD_BYTES,
        )
    }

    fn import_from_path_with_limits(
        input_path: &Path,
        history: &HistoryStore,
        vault: Option<&VaultService>,
        passphrase: Option<&[u8]>,
        max_manifest_bytes: u64,
        max_payload_bytes: u64,
    ) -> Result<(CbxImportStats, Option<PortablePreferences>), ClipboardXError> {
        let file = File::open(input_path)
            .map_err(|err| ArchiveError::Io(format!("open cbx archive failed: {err}")))?;
        let mut zip = ZipArchive::new(file).map_err(|err| {
            ArchiveError::InvalidFormat(format!("read zip container failed: {err}"))
        })?;

        let manifest: CbxManifest = {
            let mut mf = zip.by_name("manifest.json").map_err(|err| {
                ArchiveError::InvalidFormat(format!("missing manifest.json: {err}"))
            })?;
            if mf.size() > max_manifest_bytes {
                return Err(ArchiveError::InvalidFormat(format!(
                    "manifest.json exceeds maximum allowed size of {max_manifest_bytes} bytes"
                ))
                .into());
            }
            let raw = read_zip_entry_bounded(&mut mf, "manifest.json", max_manifest_bytes)?;
            serde_json::from_slice(&raw)
                .map_err(|err| ArchiveError::InvalidFormat(format!("corrupt manifest: {err}")))?
        };

        if !matches!(
            manifest.format_version,
            ARCHIVE_FORMAT_VERSION_V1 | ARCHIVE_FORMAT_VERSION_V2
        ) {
            return Err(ArchiveError::InvalidFormat(format!(
                "unsupported archive format_version {}",
                manifest.format_version
            ))
            .into());
        }

        let bundle_bytes: Zeroizing<Vec<u8>> = if manifest.encrypted {
            let pass = passphrase.ok_or(ArchiveError::BadPassphrase)?;
            let salt_hex = manifest.salt_hex.as_deref().ok_or_else(|| {
                ArchiveError::InvalidFormat("missing salt in manifest".to_owned())
            })?;
            let nonce_hex = manifest.nonce_hex.as_deref().ok_or_else(|| {
                ArchiveError::InvalidFormat("missing nonce in manifest".to_owned())
            })?;

            let salt = hex::decode(salt_hex)
                .map_err(|err| ArchiveError::InvalidFormat(format!("decode salt: {err}")))?;
            let nonce_raw = hex::decode(nonce_hex)
                .map_err(|err| ArchiveError::InvalidFormat(format!("decode nonce: {err}")))?;
            if nonce_raw.len() != NONCE_LEN {
                return Err(
                    ArchiveError::InvalidFormat("invalid archive nonce length".to_owned()).into(),
                );
            }
            let mut nonce_arr = [0u8; NONCE_LEN];
            nonce_arr.copy_from_slice(&nonce_raw);

            let cipher_bytes = {
                let mut pf = zip.by_name("payload.enc").map_err(|err| {
                    ArchiveError::InvalidFormat(format!("missing payload.enc: {err}"))
                })?;
                if pf.size() > max_payload_bytes {
                    return Err(ArchiveError::InvalidFormat(format!(
                        "payload.enc exceeds maximum allowed size of {max_payload_bytes} bytes"
                    ))
                    .into());
                }
                read_zip_entry_bounded(&mut pf, "payload.enc", max_payload_bytes)?
            };

            let aad_v2;
            let aad: &[u8] = if manifest.format_version == ARCHIVE_FORMAT_VERSION_V2 {
                aad_v2 = build_archive_v2_aad(&manifest);
                &aad_v2
            } else {
                ARCHIVE_AAD_V1
            };
            let key = derive_archive_key(pass, &salt)?;
            let cipher = XChaCha20Poly1305::new((&*key).into());
            Zeroizing::new(
                cipher
                    .decrypt(
                        &XNonce::from(nonce_arr),
                        Payload {
                            msg: &cipher_bytes,
                            aad,
                        },
                    )
                    .map_err(|_| ArchiveError::BadPassphrase)?,
            )
        } else {
            let mut pf = zip.by_name("payload.json").map_err(|err| {
                ArchiveError::InvalidFormat(format!("missing payload.json: {err}"))
            })?;
            if pf.size() > max_payload_bytes {
                return Err(ArchiveError::InvalidFormat(format!(
                    "payload.json exceeds maximum allowed size of {max_payload_bytes} bytes"
                ))
                .into());
            }
            let raw = read_zip_entry_bounded(&mut pf, "payload.json", max_payload_bytes)?;
            Zeroizing::new(raw)
        };

        let bundle: CbxBundle = serde_json::from_slice(&bundle_bytes)
            .map_err(|err| ArchiveError::InvalidFormat(format!("corrupt bundle payload: {err}")))?;

        // 1. Recreate groups and map old group IDs to local DB group IDs.
        let existing_groups = history.taxonomy().list_groups()?;
        let mut groups_created = 0usize;
        let mut group_map: HashMap<i64, GroupId> = HashMap::new();
        for g in &bundle.groups {
            let already = existing_groups.iter().any(|eg| eg.name == g.name);
            let local_gid = history.taxonomy().create_group(&g.name, g.created_at_ms)?;
            if !already {
                groups_created += 1;
            }
            group_map.insert(g.id.0, local_gid);
        }

        // 2. Restore decrypted blob payloads into local CAS encrypted BlobStore.
        let mut blob_remap: HashMap<String, String> = HashMap::new();
        for (old_hash, plain_bytes) in &bundle.blobs_raw {
            let new_hash = history.blobs().put_bytes(plain_bytes)?;
            blob_remap.insert(old_hash.clone(), new_hash);
        }

        // 3. Merge history items idempotently by content_hash.
        let mut history_imported = 0usize;
        let mut history_skipped_duplicates = 0usize;
        for archived in &bundle.history_items {
            let item = &archived.item;
            let mapped_group = item
                .summary
                .group_id
                .and_then(|old_gid| group_map.get(&old_gid.0).copied());
            let mapped_thumb = item
                .summary
                .thumb_ref
                .as_ref()
                .map(|old| blob_remap.get(old).cloned().unwrap_or_else(|| old.clone()));
            let restored_formats = reconstruct_archived_formats(
                history.blobs().as_ref(),
                archived,
                &blob_remap,
                &bundle.blobs_raw,
            )?;

            let indexed_text = truncate_utf8_bytes(&item.full_text, SEARCH_TEXT_INDEX_LIMIT_BYTES);
            let rec = NewClipRecord {
                content_hash: item.summary.content_hash.clone(),
                kind: item.summary.kind,
                subtype: item.summary.subtype,
                detected_lang: item.summary.detected_lang.clone(),
                preview_text: sanitize_preview_text(&item.summary.preview_text),
                search_text: indexed_text.to_owned(),
                pinyin_index: build_pinyin_index(indexed_text),
                thumb_ref: mapped_thumb,
                meta_json: item.summary.meta_json.clone(),
                source_app_name: item.summary.source_app_name.clone(),
                source_app_id: None,
                byte_size: item.summary.byte_size,
                timestamp_ms: item.summary.updated_at_ms,
                formats: restored_formats,
            };

            let inserted = history.clips().import_item_with_options(
                &rec,
                &ImportClipOptions {
                    is_favorite: item.summary.is_favorite,
                    pin_order: item.summary.pin_order,
                    group_id: mapped_group,
                    alias: &item.summary.alias,
                    ocr_text: &item.summary.ocr_text,
                    derived_text: item.summary.derived_text.as_deref(),
                    tags: &item.summary.tags,
                    created_at_ms: item.summary.created_at_ms,
                },
            )?;
            if inserted {
                history_imported += 1;
            } else {
                history_skipped_duplicates += 1;
            }
        }

        // 4. Import vault entries when vault is attached and unlocked, skipping exact (title, username) duplicates.
        let mut vault_imported = 0usize;
        if let Some(v) = vault
            && !bundle.vault_entries.is_empty()
            && let Ok(existing_vault) = v.export_all_entries()
        {
            let mut seen: HashSet<(String, String)> = existing_vault
                .iter()
                .map(|e| (e.title.clone(), e.username.clone()))
                .collect();
            for entry in &bundle.vault_entries {
                let key = (entry.title.clone(), entry.username.clone());
                if !seen.contains(&key) {
                    let draft = VaultEntryDraft {
                        title: entry.title.clone(),
                        username: entry.username.clone(),
                        password: entry.password.clone(),
                        login_url: entry.login_url.clone(),
                        category: entry.category,
                        totp_secret: entry.totp_secret.clone(),
                        note: entry.note.clone(),
                        auto_submit: entry.auto_submit,
                    };
                    if v.create_entry(&draft).is_ok() {
                        seen.insert(key);
                        vault_imported += 1;
                    }
                }
            }
        }

        // 5. Fault-tolerantly parse optional bundled `PortablePreferences` without failing import.
        let restored_prefs = bundle
            .app_config
            .and_then(parse_archived_preferences_tolerant);
        let config_imported = restored_prefs.is_some();
        let source_os = manifest.source_os.as_deref().and_then(OsKind::parse_code);

        Ok((
            CbxImportStats {
                history_imported,
                history_skipped_duplicates,
                groups_created,
                vault_imported,
                encrypted: manifest.encrypted,
                config_imported,
                source_os,
            },
            restored_prefs,
        ))
    }
}

/// Restores `1:N` `item_formats` rows for an imported `.cbx` clip item, using native v2
/// `stored_formats` when present and falling back cleanly to legacy v1 `payload_inline`/`blob_ref`.
fn reconstruct_archived_formats(
    blobs: &dyn cbx_model::BlobStorePort,
    archived: &CbxArchivedClipItem,
    blob_remap: &HashMap<String, String>,
    blobs_raw: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<NewFormatRecord>, ClipboardXError> {
    if !archived.stored_formats.is_empty() {
        return Ok(archived
            .stored_formats
            .iter()
            .map(|fmt| NewFormatRecord {
                tier: fmt.tier,
                os_kind: fmt.os_kind,
                format_name: fmt.format_name.clone(),
                inline_data: fmt.inline_data.clone(),
                blob_hash: fmt
                    .blob_hash
                    .as_ref()
                    .map(|old| blob_remap.get(old).cloned().unwrap_or_else(|| old.clone())),
                byte_size: fmt.byte_size,
            })
            .collect());
    }

    let item = &archived.item;
    let legacy_blob = archived.blob_ref.as_deref();
    let mapped_blob = legacy_blob.map(|old| {
        blob_remap
            .get(old)
            .cloned()
            .unwrap_or_else(|| old.to_owned())
    });

    match item.summary.kind {
        ClipKind::Image => Ok(mapped_blob
            .map(|h| {
                vec![NewFormatRecord::canonical_blob(
                    CANONICAL_MIME_IMAGE_PNG,
                    h,
                    item.summary.byte_size,
                )]
            })
            .unwrap_or_default()),
        ClipKind::Files => {
            let paths = archived
                .payload_inline
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                .unwrap_or_else(|| {
                    item.full_text
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(str::to_owned)
                        .collect()
                });
            let joined = paths.join("\n");
            Ok(vec![stage_canonical_bytes(
                blobs,
                CANONICAL_MIME_URI_LIST,
                joined.as_bytes(),
            )?])
        }
        ClipKind::RichText => {
            let json_text: Option<String> = archived.payload_inline.clone().or_else(|| {
                legacy_blob
                    .and_then(|old| blobs_raw.get(old))
                    .and_then(|bytes| String::from_utf8(bytes.clone()).ok())
            });
            if let Some(raw) = json_text
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            {
                let mut out = Vec::new();
                let plain = val
                    .get("plain")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&item.full_text);
                out.push(stage_canonical_bytes(
                    blobs,
                    CANONICAL_MIME_TEXT_PLAIN,
                    plain.as_bytes(),
                )?);
                if let Some(h) = val
                    .get("html")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    out.push(stage_canonical_bytes(
                        blobs,
                        CANONICAL_MIME_TEXT_HTML,
                        h.as_bytes(),
                    )?);
                }
                if let Some(r) = val
                    .get("rtf")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    out.push(stage_canonical_bytes(
                        blobs,
                        CANONICAL_MIME_TEXT_RTF,
                        r.as_bytes(),
                    )?);
                }
                return Ok(out);
            }
            if let Some(h) = mapped_blob {
                Ok(vec![NewFormatRecord::canonical_blob(
                    CANONICAL_MIME_TEXT_PLAIN,
                    h,
                    item.summary.byte_size,
                )])
            } else {
                Ok(vec![stage_canonical_bytes(
                    blobs,
                    CANONICAL_MIME_TEXT_PLAIN,
                    item.full_text.as_bytes(),
                )?])
            }
        }
        ClipKind::Text => {
            if let Some(h) = mapped_blob {
                Ok(vec![NewFormatRecord::canonical_blob(
                    CANONICAL_MIME_TEXT_PLAIN,
                    h,
                    item.summary.byte_size,
                )])
            } else {
                let text = archived
                    .payload_inline
                    .as_deref()
                    .unwrap_or(&item.full_text);
                Ok(vec![stage_canonical_bytes(
                    blobs,
                    CANONICAL_MIME_TEXT_PLAIN,
                    text.as_bytes(),
                )?])
            }
        }
    }
}

/// Fault-tolerantly decodes an optional `app_config` JSON payload from a `.cbx` bundle into
/// [`PortablePreferences`], automatically ignoring machine-local or window-geometry keys.
fn parse_archived_preferences_tolerant(raw: serde_json::Value) -> Option<PortablePreferences> {
    if let Ok(prefs) = serde_json::from_value::<PortablePreferences>(raw.clone()) {
        return Some(prefs);
    }

    let serde_json::Value::Object(incoming) = raw else {
        tracing::warn!("ignoring malformed non-object app_config in .cbx archive");
        return None;
    };

    let Ok(serde_json::Value::Object(mut merged)) =
        serde_json::to_value(PortablePreferences::default())
    else {
        return None;
    };

    let mut applied_any = false;
    for (key, value) in incoming {
        if !merged.contains_key(&key) {
            continue;
        }
        let prev = merged.insert(key.clone(), value);
        if serde_json::from_value::<PortablePreferences>(serde_json::Value::Object(merged.clone()))
            .is_ok()
        {
            applied_any = true;
        } else {
            tracing::warn!(field = %key, "skipping incompatible app_config field in .cbx archive");
            if let Some(old_val) = prev {
                merged.insert(key, old_val);
            } else {
                merged.remove(&key);
            }
        }
    }

    if !applied_any {
        return None;
    }

    serde_json::from_value::<PortablePreferences>(serde_json::Value::Object(merged)).ok()
}

fn build_archive_v2_aad(manifest: &CbxManifest) -> Vec<u8> {
    let mut aad = Vec::with_capacity(192);
    aad.extend_from_slice(ARCHIVE_AAD_V2_PREFIX);
    aad.push(manifest.format_version);
    aad.push(u8::from(manifest.encrypted));
    aad.push(u8::from(manifest.includes_config));
    aad.extend_from_slice(&(manifest.created_at_ms as u64).to_le_bytes());
    aad.extend_from_slice(&(manifest.history_count as u64).to_le_bytes());
    aad.extend_from_slice(&(manifest.group_count as u64).to_le_bytes());
    aad.extend_from_slice(&(manifest.vault_count as u64).to_le_bytes());
    for opt in [
        manifest.source_os.as_deref(),
        manifest.salt_hex.as_deref(),
        manifest.nonce_hex.as_deref(),
    ] {
        match opt {
            Some(value) => {
                aad.push(1);
                let bytes = value.as_bytes();
                aad.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                aad.extend_from_slice(bytes);
            }
            None => {
                aad.push(0);
            }
        }
    }
    aad
}

fn read_zip_entry_bounded<R: Read>(
    entry: &mut R,
    entry_name: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, ArchiveError> {
    let mut raw = Vec::new();
    let limit = max_bytes.saturating_add(1);
    entry
        .take(limit)
        .read_to_end(&mut raw)
        .map_err(|err| ArchiveError::Io(format!("read {entry_name} failed: {err}")))?;
    if raw.len() as u64 > max_bytes {
        return Err(ArchiveError::InvalidFormat(format!(
            "{entry_name} exceeds maximum allowed size of {max_bytes} bytes"
        )));
    }
    Ok(raw)
}

fn derive_archive_key(
    passphrase: &[u8],
    salt: &[u8],
) -> Result<Zeroizing<[u8; KEY_LEN]>, ClipboardXError> {
    let params = Params::new(64 * 1024, 3, 1, Some(KEY_LEN))
        .map_err(|err| ArchiveError::InvalidFormat(format!("invalid argon2 params: {err}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    argon2
        .hash_password_into(passphrase, salt, &mut *key)
        .map_err(|err| ArchiveError::InvalidFormat(format!("argon2id KDF failed: {err}")))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::Arc;

    use cbx_model::{SecretStore, StorageError};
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
                if msg.contains("exceeds maximum allowed size")
        ));

        // 2. Oversized plaintext payload.json rejected via configurable payload limit.
        let plain_manifest = serde_json::to_vec(&CbxManifest {
            format_version: 1,
            created_at_ms: 0,
            encrypted: false,
            history_count: 0,
            group_count: 0,
            vault_count: 0,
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
                if msg.contains("exceeds maximum allowed size")
        ));

        // 3. Oversized encrypted payload.enc rejected before AEAD decryption.
        let enc_manifest = serde_json::to_vec(&CbxManifest {
            format_version: 1,
            created_at_ms: 0,
            encrypted: true,
            history_count: 0,
            group_count: 0,
            vault_count: 0,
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
                if msg.contains("exceeds maximum allowed size")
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
        cfg.portable.locale = cbx_model::Locale::EnUs;
        cfg.portable.ui_scale_percent = 125;
        cfg.portable.mask_sensitive_preview = false;
        cfg.window.remembered_window_origin = Some((1920, 420));
        cfg.window.remembered_window_height = Some(680.0);
        cfg.window.remembered_slim_width = Some(380.0);
        cfg.window.remembered_dual_width = Some(860.0);
        cfg.window.hover_preview_height = Some(300.0);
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
        assert_eq!(restored.locale, cbx_model::Locale::EnUs);
        assert_eq!(restored.ui_scale_percent, 125);
        assert!(!restored.mask_sensitive_preview);

        // 2. Legacy archive without `includes_config` or `app_config` stays compatible.
        let legacy_path = dir.join("legacy.cbx");
        let legacy_manifest = br#"{"format_version":1,"created_at_ms":1,"encrypted":false,"history_count":0,"group_count":0,"vault_count":0,"salt_hex":null,"nonce_hex":null}"#;
        let legacy_payload =
            br#"{"groups":[],"history_items":[],"vault_entries":[],"blobs_raw":{}}"#;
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
        let (partial_stats, partial_cfg_opt) = CbxArchive::import_from_path_with_config(
            &partial_corrupt_path,
            &dst_history,
            None,
            None,
        )?;
        assert!(partial_stats.config_imported);
        let partial_cfg = partial_cfg_opt.ok_or("expected partial restored preferences")?;
        assert_eq!(partial_cfg.locale, cbx_model::Locale::EnUs);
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
        mac_cfg.portable.locale = cbx_model::Locale::EnUs;
        mac_cfg.portable.ui_scale_percent = 120;
        mac_cfg.portable.compact_hotkey = "Cmd+\\".to_owned();
        mac_cfg.portable.pause_hotkey = "Cmd+Opt+P".to_owned();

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
        assert_eq!(merged_on_win.portable.locale, cbx_model::Locale::EnUs);
        assert_eq!(merged_on_win.portable.ui_scale_percent, 120);
        assert_eq!(merged_on_win.portable.toggle_hotkey, "Alt+V");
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
        assert_eq!(merged_same_mac.portable.compact_hotkey, "Cmd+\\");
        assert_eq!(merged_same_mac.portable.pause_hotkey, "Cmd+Opt+P");

        // 3. Legacy archive without `source_os` carrying Windows `Alt+V` or `Win+V` imported onto macOS
        //    preserves local macOS `Cmd+Shift+V`; legacy `Cmd+Shift+V` imported onto Linux preserves `Alt+V`.
        let mut legacy_win_prefs = PortablePreferences::default_for_os(OsKind::Windows);
        legacy_win_prefs.pause_hotkey = "Win+Alt+P".to_owned();
        let merged_legacy_on_mac =
            merge_imported_preferences_for_os(&mac_local, legacy_win_prefs, None, OsKind::MacOs);
        assert_eq!(merged_legacy_on_mac.portable.toggle_hotkey, "Cmd+Shift+V");
        assert_eq!(merged_legacy_on_mac.portable.pause_hotkey, "Ctrl+Alt+P");

        let linux_local = AppConfig::default_for_os(OsKind::Linux);
        let merged_legacy_mac_on_linux =
            merge_imported_preferences_for_os(&linux_local, mac_cfg.portable, None, OsKind::Linux);
        assert_eq!(merged_legacy_mac_on_linux.portable.toggle_hotkey, "Alt+V");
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
}
