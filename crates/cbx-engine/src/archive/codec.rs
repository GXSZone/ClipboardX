//! Wire types, AAD builders, bounded ZIP readers, legacy format reconstruction, and fault-tolerant
//! preference merging for `.cbx` migration archives (`v1`, `v2`, and streaming per-blob `v3`).

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use cbx_domain::NewFormatRecord;
use cbx_domain::{
    AppConfig, ArchiveError, CANONICAL_MIME_IMAGE_PNG, CANONICAL_MIME_TEXT_HTML,
    CANONICAL_MIME_TEXT_PLAIN, CANONICAL_MIME_TEXT_RTF, CANONICAL_MIME_URI_LIST, ClipItem,
    ClipKind, ClipboardXError, FormatTier, Group, OsKind, PortablePreferences, VaultEntry,
};
use cbx_storage::{AEAD_NONCE_LEN, AeadEnvelopeKey};
use serde::{Deserialize, Serialize};

use crate::record_builder::stage_canonical_bytes;

pub(super) const ARCHIVE_AAD_V1: &[u8] = b"clipboardx.cbx.archive.v1";
const ARCHIVE_AAD_V2_PREFIX: &[u8] = b"clipboardx.cbx.archive.v2";
const ARCHIVE_AAD_V3_PREFIX: &[u8] = b"clipboardx.cbx.archive.v3";
pub(super) const ARCHIVE_V3_BLOB_MAGIC: &[u8; 8] = b"CBXARC3B";
pub(super) const ARCHIVE_FORMAT_VERSION_V1: u8 = 1;
pub(super) const ARCHIVE_FORMAT_VERSION_V2: u8 = 2;
pub(super) const ARCHIVE_FORMAT_VERSION_V3: u8 = 3;
#[cfg(test)]
pub(super) const SALT_LEN: usize = cbx_storage::AEAD_SALT_LEN;
pub(super) const NONCE_LEN: usize = AEAD_NONCE_LEN;
pub(super) const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
pub(super) const MAX_PAYLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// Merges imported [`PortablePreferences`] restored from a `.cbx` archive onto `local` while
/// preserving [`cbx_domain::LocalMachineConfig`], [`cbx_domain::WindowGeometryState`], already
/// enabled privacy protections, and OS-incompatible global hotkeys.
pub fn merge_imported_preferences_for_os(
    local: &AppConfig,
    mut imported: PortablePreferences,
    archive_source_os: Option<OsKind>,
    local_os: OsKind,
) -> AppConfig {
    imported.ignore_confidential_clipboard |= local.portable.ignore_confidential_clipboard;
    imported.filter_sensitive_secrets |= local.portable.filter_sensitive_secrets;
    imported.ignore_private_browsing |= local.portable.ignore_private_browsing;
    imported.hide_from_screen_capture |= local.portable.hide_from_screen_capture;

    let is_cross_os = matches!(archive_source_os, Some(src) if src != local_os);
    if is_cross_os {
        imported.toggle_hotkey = local.portable.toggle_hotkey.clone();
        imported.favorites_hotkey = local.portable.favorites_hotkey.clone();
        imported.compact_hotkey = local.portable.compact_hotkey.clone();
        imported.pause_hotkey = local.portable.pause_hotkey.clone();
        imported.queue_paste_hotkey = local.portable.queue_paste_hotkey.clone();
    } else {
        if !is_hotkey_compatible_with_os(&imported.toggle_hotkey, local_os, true) {
            imported.toggle_hotkey = local.portable.toggle_hotkey.clone();
        }
        if !is_hotkey_compatible_with_os(&imported.favorites_hotkey, local_os, false) {
            imported.favorites_hotkey = local.portable.favorites_hotkey.clone();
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
pub(super) struct CbxManifest {
    pub(super) format_version: u8,
    pub(super) created_at_ms: i64,
    pub(super) encrypted: bool,
    pub(super) history_count: usize,
    pub(super) group_count: usize,
    pub(super) vault_count: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub(super) blob_count: usize,
    #[serde(default)]
    pub(super) includes_config: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) source_os: Option<String>,
    pub(super) salt_hex: Option<String>,
    pub(super) nonce_hex: Option<String>,
}

const fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CbxArchiveFormat {
    pub(super) tier: FormatTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) os_kind: Option<OsKind>,
    pub(super) format_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) inline_data: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) blob_hash: Option<String>,
    pub(super) byte_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CbxArchivedClipItem {
    #[serde(flatten)]
    pub(super) item: ClipItem,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) stored_formats: Vec<CbxArchiveFormat>,
    #[serde(default, skip_serializing)]
    pub(super) payload_inline: Option<String>,
    #[serde(default, skip_serializing)]
    pub(super) blob_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CbxBundle {
    pub(super) groups: Vec<Group>,
    pub(super) history_items: Vec<CbxArchivedClipItem>,
    pub(super) vault_entries: Vec<VaultEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) blobs_raw: BTreeMap<String, Vec<u8>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) blob_hashes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) app_config: Option<serde_json::Value>,
}

pub(super) fn is_valid_sha256_hex(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn build_archive_v3_blob_aad(hash: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(28 + hash.len());
    aad.extend_from_slice(b"clipboardx.cbx.v3.blob:");
    aad.extend_from_slice(hash.as_bytes());
    aad
}

pub(super) fn build_archive_manifest_aad(manifest: &CbxManifest) -> Vec<u8> {
    if manifest.format_version == ARCHIVE_FORMAT_VERSION_V1 {
        return ARCHIVE_AAD_V1.to_vec();
    }
    let mut aad = Vec::with_capacity(208);
    if manifest.format_version == ARCHIVE_FORMAT_VERSION_V2 {
        aad.extend_from_slice(ARCHIVE_AAD_V2_PREFIX);
    } else {
        aad.extend_from_slice(ARCHIVE_AAD_V3_PREFIX);
    }
    aad.push(manifest.format_version);
    aad.push(u8::from(manifest.encrypted));
    aad.push(u8::from(manifest.includes_config));
    aad.extend_from_slice(&(manifest.created_at_ms as u64).to_le_bytes());
    aad.extend_from_slice(&(manifest.history_count as u64).to_le_bytes());
    aad.extend_from_slice(&(manifest.group_count as u64).to_le_bytes());
    aad.extend_from_slice(&(manifest.vault_count as u64).to_le_bytes());
    if manifest.format_version >= ARCHIVE_FORMAT_VERSION_V3 {
        aad.extend_from_slice(&(manifest.blob_count as u64).to_le_bytes());
    }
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
            None => aad.push(0),
        }
    }
    aad
}

pub(super) fn read_zip_entry_bounded<R: Read>(
    entry: &mut R,
    entry_name: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, ArchiveError> {
    let mut raw = Vec::new();
    let limit = max_bytes.saturating_add(1);
    entry
        .take(limit)
        .read_to_end(&mut raw)
        .map_err(|err| ArchiveError::io(format!("read {entry_name} failed: {err}")))?;
    if raw.len() as u64 > max_bytes {
        return Err(ArchiveError::invalid_format(format!(
            "{entry_name} exceeds maximum allowed size of {max_bytes} bytes"
        )));
    }
    Ok(raw)
}

pub(super) fn derive_archive_key(
    passphrase: &[u8],
    salt: &[u8],
) -> Result<AeadEnvelopeKey, ClipboardXError> {
    AeadEnvelopeKey::derive_argon2id(passphrase, salt).map_err(|err| {
        ArchiveError::invalid_format(format!("archive key derivation failed: {err}")).into()
    })
}

pub(super) fn derive_archive_key_legacy(
    passphrase: &[u8],
    salt: &[u8],
) -> Result<AeadEnvelopeKey, ClipboardXError> {
    AeadEnvelopeKey::derive_argon2id_legacy(passphrase, salt).map_err(|err| {
        ArchiveError::invalid_format(format!("archive key derivation failed: {err}")).into()
    })
}

/// Resolves an archived blob hash to a local CAS hash. Returns `Some(new_hash)` when the archive
/// remapped it during extraction or when an identical blob already exists in the local CAS;
/// returns `None` for dangling references so callers never persist a hash that cannot be read.
pub(super) fn resolve_archived_blob_ref(
    blobs: &dyn cbx_domain::BlobStorePort,
    old_hash: &str,
    blob_remap: &HashMap<String, String>,
    dangling_refs_cleared: &mut usize,
) -> Option<String> {
    if let Some(new_hash) = blob_remap.get(old_hash) {
        return Some(new_hash.clone());
    }
    if blobs.exists(old_hash) {
        return Some(old_hash.to_owned());
    }
    *dangling_refs_cleared = dangling_refs_cleared.saturating_add(1);
    None
}

pub(super) fn reconstruct_archived_formats(
    blobs: &dyn cbx_domain::BlobStorePort,
    archived: &CbxArchivedClipItem,
    blob_remap: &HashMap<String, String>,
    blobs_raw: &BTreeMap<String, Vec<u8>>,
    dangling_refs_cleared: &mut usize,
) -> Result<Vec<NewFormatRecord>, ClipboardXError> {
    if !archived.stored_formats.is_empty() {
        let mut formats = Vec::with_capacity(archived.stored_formats.len());
        for fmt in &archived.stored_formats {
            let blob_hash = match fmt.blob_hash.as_deref() {
                Some(old) => {
                    resolve_archived_blob_ref(blobs, old, blob_remap, dangling_refs_cleared)
                }
                None => None,
            };
            formats.push(NewFormatRecord {
                tier: fmt.tier,
                os_kind: fmt.os_kind,
                format_name: fmt.format_name.clone(),
                inline_data: fmt.inline_data.clone(),
                blob_hash,
                byte_size: fmt.byte_size,
            });
        }
        return Ok(formats);
    }

    let item = &archived.item;
    let legacy_blob = archived.blob_ref.as_deref();
    let mapped_blob = legacy_blob
        .and_then(|old| resolve_archived_blob_ref(blobs, old, blob_remap, dangling_refs_cleared));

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

pub(super) fn parse_archived_preferences_tolerant(
    raw: serde_json::Value,
) -> Option<PortablePreferences> {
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
