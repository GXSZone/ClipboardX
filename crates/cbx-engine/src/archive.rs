//! Streaming `.cbx` v3 migration packager (with transparent `v1` and `v2` import support)
//! backed by unified [`cbx_storage::AeadEnvelope`] authenticated encryption.
//!
//! `v3` writes each CAS blob as an individually authenticated ZIP entry (`blobs/<sha256>.enc`
//! or `blobs/<sha256>.bin`) instead of embedding all binary blobs inside an in-memory JSON map,
//! eliminating multi-gigabyte peak RAM amplification on image-heavy clipboard histories.

mod codec;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{
    AppConfig, ArchiveError, ClipboardXError, GroupId, OsKind, PortablePreferences, VaultEntryDraft,
};
use cbx_storage::{
    AEAD_NONCE_LEN, AEAD_TAG_LEN, AeadEnvelope, AeadEnvelopeKey, HistoryStore, ImportClipOptions,
    MIN_AEAD_PASSPHRASE_BYTES, NewClipRecord, generate_aead_nonce, generate_aead_salt,
    rename_replacing_with_retry, sha256_hex, unique_temp_path,
};
use zeroize::Zeroizing;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub use self::codec::merge_imported_preferences_for_os;
use self::codec::{
    ARCHIVE_FORMAT_VERSION_V1, ARCHIVE_FORMAT_VERSION_V2, ARCHIVE_FORMAT_VERSION_V3,
    ARCHIVE_V3_BLOB_MAGIC, CbxArchiveFormat, CbxArchivedClipItem, CbxBundle, CbxManifest,
    MAX_MANIFEST_BYTES, MAX_PAYLOAD_BYTES, NONCE_LEN, build_archive_manifest_aad,
    build_archive_v3_blob_aad, derive_archive_key, derive_archive_key_legacy, is_valid_sha256_hex,
    parse_archived_preferences_tolerant, read_zip_entry_bounded, reconstruct_archived_formats,
    resolve_archived_blob_ref,
};
use crate::pinyin_index::build_pinyin_index;
use crate::text_hygiene::{
    SEARCH_TEXT_INDEX_LIMIT_BYTES, sanitize_preview_text, truncate_utf8_bytes,
};
use crate::vault_service::VaultService;

/// Summary counts returned after exporting a `.cbx` migration package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CbxExportStats {
    pub history_exported: usize,
    pub groups_exported: usize,
    pub vault_exported: usize,
    pub vault_skipped_unencrypted: bool,
    pub vault_skipped_locked: bool,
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
    pub vault_skipped_duplicates: usize,
    pub encrypted: bool,
    pub config_imported: bool,
    pub source_os: Option<OsKind>,
    /// Count of `thumb_ref`/format `blob_hash` references that pointed at blobs absent from both
    /// the archive and the local CAS and were therefore cleared during import.
    pub dangling_blob_refs_cleared: usize,
}

/// Computes a length-prefixed SHA-256 fingerprint over all semantic fields of a vault entry so
/// duplicate detection never conflates distinct logins sharing a title and username and never
/// retains extra copies of plaintext secrets in memory.
fn vault_entry_dedup_digest(entry: &cbx_model::VaultEntry) -> String {
    let mut buf = Zeroizing::new(Vec::new());
    let mut push_field = |bytes: &[u8]| {
        buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        buf.extend_from_slice(bytes);
    };
    push_field(entry.title.as_bytes());
    push_field(entry.username.as_bytes());
    push_field(entry.login_url.as_bytes());
    push_field(entry.password.as_bytes());
    push_field(entry.totp_secret.as_bytes());
    push_field(entry.note.as_bytes());
    let cat_tag: u8 = match entry.category {
        cbx_model::VaultCategory::Common => 0,
        cbx_model::VaultCategory::Work => 1,
        cbx_model::VaultCategory::Server => 2,
    };
    buf.push(cat_tag);
    buf.push(u8::from(entry.auto_submit));
    sha256_hex(&buf)
}

fn read_and_verify_v3_blob(
    zip: &mut ZipArchive<File>,
    hash: &str,
    derived_key: Option<&cbx_storage::AeadEnvelopeKey>,
    remaining_budget: &mut u64,
) -> Result<Zeroizing<Vec<u8>>, ClipboardXError> {
    if !is_valid_sha256_hex(hash) {
        return Err(ArchiveError::invalid_format(format!(
            "invalid SHA-256 blob identifier in archive: {hash}"
        ))
        .into());
    }
    let framing_overhead = (ARCHIVE_V3_BLOB_MAGIC.len() + AEAD_NONCE_LEN + AEAD_TAG_LEN) as u64;
    let plain_bytes: Zeroizing<Vec<u8>> = if let Some(key) = derived_key {
        let entry_name = format!("blobs/{hash}.enc");
        let max_entry = remaining_budget.saturating_add(framing_overhead);
        let sealed = {
            let mut bf = zip.by_name(&entry_name).map_err(|err| {
                ArchiveError::invalid_format(format!(
                    "missing encrypted blob entry {entry_name}: {err}"
                ))
            })?;
            if bf.size() > max_entry {
                return Err(ArchiveError::invalid_format(format!(
                    "{entry_name} exceeds maximum allowed size of {} bytes",
                    *remaining_budget
                ))
                .into());
            }
            read_zip_entry_bounded(&mut bf, &entry_name, max_entry)?
        };
        let blob_aad = build_archive_v3_blob_aad(hash);
        AeadEnvelope::open_framed(ARCHIVE_V3_BLOB_MAGIC, key, &blob_aad, &sealed)
            .map_err(|_| ArchiveError::BadPassphrase)?
    } else {
        let entry_name = format!("blobs/{hash}.bin");
        let mut bf = zip.by_name(&entry_name).map_err(|err| {
            ArchiveError::invalid_format(format!("missing blob entry {entry_name}: {err}"))
        })?;
        if bf.size() > *remaining_budget {
            return Err(ArchiveError::invalid_format(format!(
                "{entry_name} exceeds maximum allowed size of {} bytes",
                *remaining_budget
            ))
            .into());
        }
        Zeroizing::new(read_zip_entry_bounded(
            &mut bf,
            &entry_name,
            *remaining_budget,
        )?)
    };

    let plain_len = plain_bytes.len() as u64;
    if plain_len > *remaining_budget {
        return Err(ArchiveError::invalid_format(
            "cumulative archive blobs exceed maximum allowed size".to_owned(),
        )
        .into());
    }
    *remaining_budget -= plain_len;
    if sha256_hex(&plain_bytes) != *hash {
        return Err(ArchiveError::invalid_format(format!(
            "archive blob {hash} SHA-256 content digest mismatch"
        ))
        .into());
    }
    Ok(plain_bytes)
}

/// Offline `.cbx` migration packager supporting plaintext ZIP export or
/// `Argon2id + XChaCha20-Poly1305` authenticated streaming encryption.
pub struct CbxArchive;

impl CbxArchive {
    /// Exports history, groups, streaming CAS blobs, and optional unlocked vault entries.
    pub fn export_to_path(
        output_path: &Path,
        history: &HistoryStore,
        vault: Option<&VaultService>,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxExportStats, ClipboardXError> {
        Self::export_to_path_with_config(output_path, history, vault, None, passphrase)
    }

    /// Exports history, groups, streaming CAS blobs, optional unlocked vault entries, and optional
    /// portable non-sensitive [`AppConfig`] preferences.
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

    /// Exports a streaming `v3` `.cbx` archive tagged with an explicit `source_os` identifier.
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
                .map_err(|err| ArchiveError::io(format!("create backup dir failed: {err}")))?;
        }

        let groups = history.taxonomy().list_groups()?;
        let exported_pairs = history.clips().export_all_items_with_formats()?;

        // Collect only referenced 64-hex SHA-256 hashes without loading blob bytes into memory.
        let mut blob_set = BTreeSet::new();
        let mut history_items = Vec::with_capacity(exported_pairs.len());
        for (item, formats) in exported_pairs {
            if let Some(thumb_hash) = item.summary.thumb_ref.as_deref()
                && is_valid_sha256_hex(thumb_hash)
                && history.blobs().exists(thumb_hash)
            {
                blob_set.insert(thumb_hash.to_owned());
            }
            let mut stored_formats = Vec::with_capacity(formats.len());
            for fmt in formats {
                if let Some(hash) = fmt.blob_hash.as_deref()
                    && is_valid_sha256_hex(hash)
                    && history.blobs().exists(hash)
                {
                    blob_set.insert(hash.to_owned());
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
        let blob_hashes: Vec<String> = blob_set.into_iter().collect();

        let (vault_entries, vault_skipped_unencrypted, vault_skipped_locked) =
            if let Some(v) = vault {
                if v.is_unlocked() {
                    let entries = v.export_all_entries()?;
                    if passphrase.is_some() {
                        (entries, false, false)
                    } else {
                        let has_entries = !entries.is_empty();
                        (Vec::new(), has_entries, false)
                    }
                } else if v.exists() {
                    if passphrase.is_some() {
                        (Vec::new(), false, true)
                    } else {
                        (Vec::new(), true, false)
                    }
                } else {
                    (Vec::new(), false, false)
                }
            } else {
                (Vec::new(), false, false)
            };

        let app_config = match config {
            Some(cfg) => Some(serde_json::to_value(&cfg.portable).map_err(|err| {
                ArchiveError::invalid_format(format!(
                    "serialize portable preferences failed: {err}"
                ))
            })?),
            None => None,
        };
        let config_exported = app_config.is_some();

        let bundle = CbxBundle {
            groups,
            history_items,
            vault_entries,
            blobs_raw: BTreeMap::new(),
            blob_hashes,
            app_config,
        };

        let stats = CbxExportStats {
            history_exported: bundle.history_items.len(),
            groups_exported: bundle.groups.len(),
            vault_exported: bundle.vault_entries.len(),
            vault_skipped_unencrypted,
            vault_skipped_locked,
            blobs_exported: bundle.blob_hashes.len(),
            encrypted: passphrase.is_some(),
            config_exported,
        };

        let bundle_json = Zeroizing::new(serde_json::to_vec(&bundle).map_err(|err| {
            ArchiveError::invalid_format(format!("serialize bundle failed: {err}"))
        })?);

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        let (manifest, derived_key, encrypted_payload) = if let Some(pass) = passphrase {
            if pass.len() < MIN_AEAD_PASSPHRASE_BYTES {
                return Err(ArchiveError::invalid_format(
                    "archive passphrase must be at least 8 bytes".to_owned(),
                )
                .into());
            }
            let salt = generate_aead_salt();
            let nonce_bytes = generate_aead_nonce();
            let m = CbxManifest {
                format_version: ARCHIVE_FORMAT_VERSION_V3,
                created_at_ms: now_ms,
                encrypted: true,
                history_count: stats.history_exported,
                group_count: stats.groups_exported,
                vault_count: stats.vault_exported,
                blob_count: stats.blobs_exported,
                includes_config: config_exported,
                source_os: Some(source_os.as_code().to_owned()),
                salt_hex: Some(hex::encode(salt)),
                nonce_hex: Some(hex::encode(nonce_bytes)),
            };
            let aad = build_archive_manifest_aad(&m);
            let key = derive_archive_key(pass, &salt)?;
            let ciphertext = AeadEnvelope::seal_detached(&key, &nonce_bytes, &aad, &bundle_json)
                .map_err(|err| {
                    ArchiveError::invalid_format(format!("encrypt archive failed: {err}"))
                })?;
            (m, Some(key), Some(ciphertext))
        } else {
            let m = CbxManifest {
                format_version: ARCHIVE_FORMAT_VERSION_V3,
                created_at_ms: now_ms,
                encrypted: false,
                history_count: stats.history_exported,
                group_count: stats.groups_exported,
                vault_count: stats.vault_exported,
                blob_count: stats.blobs_exported,
                includes_config: config_exported,
                source_os: Some(source_os.as_code().to_owned()),
                salt_hex: None,
                nonce_hex: None,
            };
            (m, None, None)
        };

        let tmp_path = unique_temp_path(output_path, "archive.cbx");
        let write_res = (|| -> Result<(), ArchiveError> {
            let file = File::create(&tmp_path)
                .map_err(|err| ArchiveError::io(format!("create cbx archive failed: {err}")))?;
            let mut zip = ZipWriter::new(file);
            let deflated_opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            let stored_opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

            let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|err| {
                ArchiveError::invalid_format(format!("serialize manifest: {err}"))
            })?;
            zip.start_file("manifest.json", deflated_opts)
                .map_err(|err| ArchiveError::io(format!("zip manifest start: {err}")))?;
            zip.write_all(&manifest_bytes)
                .map_err(|err| ArchiveError::io(format!("zip manifest write: {err}")))?;

            if let Some(cipher_bytes) = encrypted_payload {
                zip.start_file("payload.enc", stored_opts)
                    .map_err(|err| ArchiveError::io(format!("zip payload start: {err}")))?;
                zip.write_all(&cipher_bytes)
                    .map_err(|err| ArchiveError::io(format!("zip payload write: {err}")))?;
            } else {
                zip.start_file("payload.json", deflated_opts)
                    .map_err(|err| ArchiveError::io(format!("zip payload start: {err}")))?;
                zip.write_all(&bundle_json)
                    .map_err(|err| ArchiveError::io(format!("zip payload write: {err}")))?;
            }

            // Stream CAS blobs one entry at a time so peak memory stays bounded to 1 blob.
            for hash in &bundle.blob_hashes {
                let plain_blob = history.blobs().get_bytes(hash).map_err(|err| {
                    ArchiveError::io(format!("read CAS blob {hash} for export failed: {err}"))
                })?;
                if let Some(ref key) = derived_key {
                    let blob_aad = build_archive_v3_blob_aad(hash);
                    let sealed = AeadEnvelope::seal_framed(
                        ARCHIVE_V3_BLOB_MAGIC,
                        key,
                        &blob_aad,
                        &plain_blob,
                    )
                    .map_err(|err| {
                        ArchiveError::invalid_format(format!(
                            "encrypt CAS blob {hash} failed: {err}"
                        ))
                    })?;
                    let entry_name = format!("blobs/{hash}.enc");
                    zip.start_file(&entry_name, stored_opts).map_err(|err| {
                        ArchiveError::io(format!("zip blob start {entry_name}: {err}"))
                    })?;
                    zip.write_all(&sealed).map_err(|err| {
                        ArchiveError::io(format!("zip blob write {entry_name}: {err}"))
                    })?;
                } else {
                    let entry_name = format!("blobs/{hash}.bin");
                    zip.start_file(&entry_name, deflated_opts).map_err(|err| {
                        ArchiveError::io(format!("zip blob start {entry_name}: {err}"))
                    })?;
                    zip.write_all(&plain_blob).map_err(|err| {
                        ArchiveError::io(format!("zip blob write {entry_name}: {err}"))
                    })?;
                }
            }

            let file = zip
                .finish()
                .map_err(|err| ArchiveError::io(format!("zip finalize failed: {err}")))?;
            file.sync_all()
                .map_err(|err| ArchiveError::io(format!("sync cbx archive failed: {err}")))?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }

        if let Err(err) = rename_replacing_with_retry(&tmp_path, output_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(ArchiveError::io(format!("commit cbx file failed: {err}")).into());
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

    /// Imports a `v1`, `v2`, or streaming `v3` `.cbx` archive idempotently into `history`.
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

    pub(crate) fn import_from_path_with_limits(
        input_path: &Path,
        history: &HistoryStore,
        vault: Option<&VaultService>,
        passphrase: Option<&[u8]>,
        max_manifest_bytes: u64,
        max_payload_bytes: u64,
    ) -> Result<(CbxImportStats, Option<PortablePreferences>), ClipboardXError> {
        let file = File::open(input_path)
            .map_err(|err| ArchiveError::io(format!("open cbx archive failed: {err}")))?;
        let mut zip = ZipArchive::new(file).map_err(|err| {
            ArchiveError::invalid_format(format!("read zip container failed: {err}"))
        })?;

        let manifest: CbxManifest = {
            let mut mf = zip.by_name("manifest.json").map_err(|err| {
                ArchiveError::invalid_format(format!("missing manifest.json: {err}"))
            })?;
            if mf.size() > max_manifest_bytes {
                return Err(ArchiveError::invalid_format(format!(
                    "manifest.json exceeds maximum allowed size of {max_manifest_bytes} bytes"
                ))
                .into());
            }
            let raw = read_zip_entry_bounded(&mut mf, "manifest.json", max_manifest_bytes)?;
            serde_json::from_slice(&raw)
                .map_err(|err| ArchiveError::invalid_format(format!("corrupt manifest: {err}")))?
        };

        if !matches!(
            manifest.format_version,
            ARCHIVE_FORMAT_VERSION_V1 | ARCHIVE_FORMAT_VERSION_V2 | ARCHIVE_FORMAT_VERSION_V3
        ) {
            return Err(ArchiveError::invalid_format(format!(
                "unsupported archive format_version {}",
                manifest.format_version
            ))
            .into());
        }

        let (derived_key, bundle_bytes) =
            read_manifest_payload(&mut zip, &manifest, passphrase, max_payload_bytes)?;

        let initial_blob_budget = max_payload_bytes.saturating_sub(bundle_bytes.len() as u64);
        let bundle: CbxBundle = serde_json::from_slice(&bundle_bytes).map_err(|err| {
            ArchiveError::invalid_format(format!("corrupt bundle payload: {err}"))
        })?;

        // 1. Validate every streaming v3 blob entry (presence, size budget, AEAD auth, and SHA-256)
        //    and unlocked vault readability before mutating groups, blobs, or history records so a
        //    corrupt or truncated archive never leaves orphaned groups in SQLite.
        if manifest.format_version >= ARCHIVE_FORMAT_VERSION_V3 {
            if bundle.blob_hashes.len() != manifest.blob_count {
                return Err(ArchiveError::invalid_format(format!(
                    "archive blob_count mismatch: manifest={} bundle={}",
                    manifest.blob_count,
                    bundle.blob_hashes.len()
                ))
                .into());
            }
            let mut verify_budget = initial_blob_budget;
            for hash in &bundle.blob_hashes {
                let _verified = read_and_verify_v3_blob(
                    &mut zip,
                    hash,
                    derived_key.as_ref(),
                    &mut verify_budget,
                )?;
            }
        }

        let existing_vault_digests: Option<HashSet<String>> = if let Some(v) = vault
            && !bundle.vault_entries.is_empty()
            && v.is_unlocked()
        {
            let existing = v.export_all_entries()?;
            Some(existing.iter().map(vault_entry_dedup_digest).collect())
        } else {
            None
        };

        // 2. Restore legacy inline blobs (`v1`/`v2`) and streaming per-entry blobs (`v3`).
        let mut blob_remap: HashMap<String, String> = HashMap::new();
        for (old_hash, plain_bytes) in &bundle.blobs_raw {
            let new_hash = history.blobs().put_bytes(plain_bytes)?;
            blob_remap.insert(old_hash.clone(), new_hash);
        }

        if manifest.format_version >= ARCHIVE_FORMAT_VERSION_V3 {
            let mut commit_budget = initial_blob_budget;
            for hash in &bundle.blob_hashes {
                let plain_bytes = read_and_verify_v3_blob(
                    &mut zip,
                    hash,
                    derived_key.as_ref(),
                    &mut commit_budget,
                )?;
                let new_hash = history.blobs().put_bytes(&plain_bytes)?;
                blob_remap.insert(hash.clone(), new_hash);
            }
        }

        // 3. Recreate groups and map old group IDs to local DB group IDs after blob validation.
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

        // 4. Merge history items idempotently by content_hash.
        let (history_imported, history_skipped_duplicates, dangling_blob_refs_cleared) =
            import_archived_history_items(history, &bundle, &group_map, &blob_remap)?;

        // 5. Import vault entries when vault is attached and unlocked, deduplicating by full
        //    semantic identity rather than `(title, username)` alone.
        let (vault_imported, vault_skipped_duplicates) =
            import_archived_vault_entries(vault, existing_vault_digests, &bundle.vault_entries)?;

        // 6. Fault-tolerantly parse optional bundled `PortablePreferences`.
        let restored_prefs = bundle
            .app_config
            .and_then(parse_archived_preferences_tolerant);
        let config_imported = restored_prefs.is_some();
        let source_os = manifest.source_os.as_deref().and_then(OsKind::parse_code);
        if dangling_blob_refs_cleared > 0 {
            tracing::warn!(
                dangling_blob_refs_cleared,
                "imported archive referenced blobs absent from both archive and local CAS; references cleared"
            );
        }

        Ok((
            CbxImportStats {
                history_imported,
                history_skipped_duplicates,
                groups_created,
                vault_imported,
                vault_skipped_duplicates,
                encrypted: manifest.encrypted,
                config_imported,
                source_os,
                dangling_blob_refs_cleared,
            },
            restored_prefs,
        ))
    }
}

/// Reads and decrypts (or reads plain JSON) the archive payload entry within the size budget.
fn read_manifest_payload(
    zip: &mut ZipArchive<File>,
    manifest: &CbxManifest,
    passphrase: Option<&[u8]>,
    max_payload_bytes: u64,
) -> Result<(Option<AeadEnvelopeKey>, Zeroizing<Vec<u8>>), ClipboardXError> {
    if manifest.encrypted {
        let pass = passphrase.ok_or(ArchiveError::BadPassphrase)?;
        let salt_hex = manifest
            .salt_hex
            .as_deref()
            .ok_or_else(|| ArchiveError::invalid_format("missing salt in manifest".to_owned()))?;
        let nonce_hex = manifest
            .nonce_hex
            .as_deref()
            .ok_or_else(|| ArchiveError::invalid_format("missing nonce in manifest".to_owned()))?;
        let salt = hex::decode(salt_hex)
            .map_err(|err| ArchiveError::invalid_format(format!("decode salt: {err}")))?;
        let nonce_raw = hex::decode(nonce_hex)
            .map_err(|err| ArchiveError::invalid_format(format!("decode nonce: {err}")))?;
        if nonce_raw.len() != NONCE_LEN {
            return Err(
                ArchiveError::invalid_format("invalid archive nonce length".to_owned()).into(),
            );
        }
        let mut nonce_arr = [0u8; NONCE_LEN];
        nonce_arr.copy_from_slice(&nonce_raw);

        let cipher_bytes = {
            let mut pf = zip.by_name("payload.enc").map_err(|err| {
                ArchiveError::invalid_format(format!("missing payload.enc: {err}"))
            })?;
            if pf.size() > max_payload_bytes {
                return Err(ArchiveError::invalid_format(format!(
                    "payload.enc exceeds maximum allowed size of {max_payload_bytes} bytes"
                ))
                .into());
            }
            read_zip_entry_bounded(&mut pf, "payload.enc", max_payload_bytes)?
        };

        let aad = build_archive_manifest_aad(manifest);
        let key = derive_archive_key_legacy(pass, &salt)?;
        let opened = AeadEnvelope::open_detached(&key, &nonce_arr, &aad, &cipher_bytes)
            .map_err(|_| ArchiveError::BadPassphrase)?;
        Ok((Some(key), opened))
    } else {
        let mut pf = zip
            .by_name("payload.json")
            .map_err(|err| ArchiveError::invalid_format(format!("missing payload.json: {err}")))?;
        if pf.size() > max_payload_bytes {
            return Err(ArchiveError::invalid_format(format!(
                "payload.json exceeds maximum allowed size of {max_payload_bytes} bytes"
            ))
            .into());
        }
        let raw = read_zip_entry_bounded(&mut pf, "payload.json", max_payload_bytes)?;
        Ok((None, Zeroizing::new(raw)))
    }
}

/// Imports archived history items idempotently, remapping groups/blobs and returning counters.
fn import_archived_history_items(
    history: &HistoryStore,
    bundle: &CbxBundle,
    group_map: &HashMap<i64, GroupId>,
    blob_remap: &HashMap<String, String>,
) -> Result<(usize, usize, usize), ClipboardXError> {
    let mut history_imported = 0usize;
    let mut history_skipped_duplicates = 0usize;
    let mut dangling_blob_refs_cleared = 0usize;
    for archived in &bundle.history_items {
        let item = &archived.item;
        let mapped_group = item
            .summary
            .group_id
            .and_then(|old_gid| group_map.get(&old_gid.0).copied());
        // A thumbnail hash missing from both the archive and the local CAS must be dropped
        // instead of persisting a dangling reference that later reads cannot resolve.
        let mapped_thumb = item.summary.thumb_ref.as_deref().and_then(|old| {
            resolve_archived_blob_ref(
                history.blobs().as_ref(),
                old,
                blob_remap,
                &mut dangling_blob_refs_cleared,
            )
        });
        let restored_formats = reconstruct_archived_formats(
            history.blobs().as_ref(),
            archived,
            blob_remap,
            &bundle.blobs_raw,
            &mut dangling_blob_refs_cleared,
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
    Ok((
        history_imported,
        history_skipped_duplicates,
        dangling_blob_refs_cleared,
    ))
}

/// Imports vault entries into an unlocked vault, deduplicating by semantic identity digest.
fn import_archived_vault_entries(
    vault: Option<&VaultService>,
    existing_vault_digests: Option<HashSet<String>>,
    entries: &[cbx_model::VaultEntry],
) -> Result<(usize, usize), ClipboardXError> {
    let mut vault_imported = 0usize;
    let mut vault_skipped_duplicates = 0usize;
    if let Some(v) = vault
        && let Some(mut seen) = existing_vault_digests
    {
        for entry in entries {
            let key = vault_entry_dedup_digest(entry);
            if seen.contains(&key) {
                vault_skipped_duplicates += 1;
                continue;
            }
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
            v.create_entry(&draft)?;
            seen.insert(key);
            vault_imported += 1;
        }
    }
    Ok((vault_imported, vault_skipped_duplicates))
}
