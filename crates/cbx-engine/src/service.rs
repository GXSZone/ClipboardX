//! Central clipboard history ingestion, deduplication, query orchestration,
//! undo snapshot capture/restore, and payload reconstruction for paste write-back.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{
    AppConfig, CapturedClipboardEvent, ClipItem, ClipItemId, ClipKind, ClipSummary,
    ClipboardPayload, ClipboardXError, FilterTab, Group, GroupId, PinMoveDirection,
    RetentionPolicy, SemanticInsights, SmartSubtype, extract_visible_text_from_html,
};
use cbx_storage_blob::sha256_hex;
use cbx_storage_sqlite::{HistoryStore, ImportClipOptions, NewClipRecord, SearchCandidate};
use serde_json::{Map, Value, json};

use crate::inspector::inspect_text;
use crate::pinyin_index::build_pinyin_index;
use crate::search::{SearchContext, filter_and_rank_candidates_with_context, parse_query};
use crate::text_hygiene::{SEARCH_TEXT_INDEX_LIMIT_BYTES, truncate_preview, truncate_utf8_bytes};

pub use crate::text_hygiene::{
    format_bytes, is_high_confidence_secret_text, matches_any_ignore_regex,
    merge_plain_texts_in_order, sanitize_preview_text, validate_ignore_regex,
};

const INLINE_TEXT_LIMIT_BYTES: usize = 64 * 1024;

/// Lossless in-memory snapshot captured immediately before deleting a clip item so
/// short-lived undo can restore metadata, pin and group state, and small encrypted CAS
/// payloads without schema changes.
#[derive(Debug, Clone)]
pub struct DeletedClipSnapshot {
    pub item: ClipItem,
    pub blob_bytes: Option<Vec<u8>>,
    pub thumb_bytes: Option<Vec<u8>>,
}

/// Central application service orchestrating clipboard ingestion, deduplication,
/// query filtering, and payload reconstruction for paste write-back.
#[derive(Clone)]
pub struct ClipboardService {
    store: HistoryStore,
}

impl ClipboardService {
    pub fn new(store: HistoryStore) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &HistoryStore {
        &self.store
    }

    /// Ingests a captured clipboard event, enforcing size guards, smart inspection,
    /// pinyin indexing, encryption of large blobs, and SHA-256 deduplication.
    pub fn ingest_event(
        &self,
        event: CapturedClipboardEvent,
        config: &AppConfig,
    ) -> Result<Option<ClipItemId>, ClipboardXError> {
        let mut record = match event.payload {
            ClipboardPayload::Text { plain } => {
                if plain.trim().is_empty() {
                    return Ok(None);
                }
                let byte_size = plain.len() as u64;
                if byte_size > config.retention.max_item_bytes {
                    return Ok(None);
                }

                let hash = sha256_hex(plain.as_bytes());
                let inspected = inspect_text(&plain);
                let preview = if config.mask_sensitive_preview
                    && let Some(sensitive) = &inspected.insights.sensitive
                {
                    sanitize_preview_text(&sensitive.masked_preview)
                } else {
                    truncate_preview(&plain)
                };
                let indexed_text = truncate_utf8_bytes(&plain, SEARCH_TEXT_INDEX_LIMIT_BYTES);
                let pinyin_idx = build_pinyin_index(indexed_text);
                let (payload_inline, blob_ref) = if plain.len() <= INLINE_TEXT_LIMIT_BYTES {
                    (Some(plain.clone()), None)
                } else {
                    let href = self.store.blobs().put_bytes(plain.as_bytes())?;
                    (None, Some(href))
                };

                let mut meta = Map::new();
                meta.insert("chars".to_owned(), json!(plain.chars().count()));
                meta.insert("lines".to_owned(), json!(plain.lines().count().max(1)));
                meta.insert("color_hex".to_owned(), json!(inspected.color_hex));
                attach_semantic_meta(&mut meta, &inspected.insights);

                NewClipRecord {
                    content_hash: hash,
                    kind: ClipKind::Text,
                    subtype: inspected.subtype,
                    detected_lang: inspected.detected_lang,
                    preview_text: preview,
                    search_text: indexed_text.to_owned(),
                    pinyin_index: pinyin_idx,
                    payload_inline,
                    blob_ref,
                    thumb_ref: None,
                    meta_json: Value::Object(meta).to_string(),
                    source_app_name: event.source_app_name,
                    source_app_id: event.source_app_id,
                    byte_size,
                    timestamp_ms: event.captured_at_ms,
                }
            }
            ClipboardPayload::RichText { plain, html, rtf } => {
                let plain = if plain.trim().is_empty() {
                    html.as_deref()
                        .and_then(extract_visible_text_from_html)
                        .unwrap_or(plain)
                } else {
                    plain
                };
                if plain.trim().is_empty() && html.is_none() && rtf.is_none() {
                    return Ok(None);
                }
                let serialized = json!({ "plain": plain, "html": html, "rtf": rtf }).to_string();
                let byte_size = serialized.len() as u64;
                if byte_size > config.retention.max_item_bytes {
                    return Ok(None);
                }

                let hash = sha256_hex(serialized.as_bytes());
                let inspected = inspect_text(&plain);
                let preview = if config.mask_sensitive_preview
                    && let Some(sensitive) = &inspected.insights.sensitive
                {
                    sanitize_preview_text(&sensitive.masked_preview)
                } else {
                    truncate_preview(&plain)
                };
                let indexed_text = truncate_utf8_bytes(&plain, SEARCH_TEXT_INDEX_LIMIT_BYTES);
                let pinyin_idx = build_pinyin_index(indexed_text);

                let (payload_inline, blob_ref) = if serialized.len() <= INLINE_TEXT_LIMIT_BYTES {
                    (Some(serialized), None)
                } else {
                    let href = self.store.blobs().put_bytes(serialized.as_bytes())?;
                    (None, Some(href))
                };

                let mut meta = Map::new();
                meta.insert("chars".to_owned(), json!(plain.chars().count()));
                meta.insert("lines".to_owned(), json!(plain.lines().count().max(1)));
                meta.insert("has_html".to_owned(), json!(html.is_some()));
                meta.insert("has_rtf".to_owned(), json!(rtf.is_some()));
                attach_semantic_meta(&mut meta, &inspected.insights);

                NewClipRecord {
                    content_hash: hash,
                    kind: ClipKind::RichText,
                    subtype: inspected.subtype,
                    detected_lang: inspected.detected_lang,
                    preview_text: preview,
                    search_text: indexed_text.to_owned(),
                    pinyin_index: pinyin_idx,
                    payload_inline,
                    blob_ref,
                    thumb_ref: None,
                    meta_json: Value::Object(meta).to_string(),
                    source_app_name: event.source_app_name,
                    source_app_id: event.source_app_id,
                    byte_size,
                    timestamp_ms: event.captured_at_ms,
                }
            }
            ClipboardPayload::Image {
                png_bytes,
                width,
                height,
            } => {
                let raw_size = png_bytes.len() as u64;
                if raw_size == 0 || raw_size > config.retention.max_item_bytes {
                    return Ok(None);
                }
                let hash = sha256_hex(&png_bytes);
                // Fast path: duplicate screenshot or image hits existing hash directly,
                // skipping PNG decoding, WebP/PNG transcoding, and thumbnail generation.
                if let Some(existing) =
                    self.store
                        .touch_if_content_hash_exists(&hash, event.captured_at_ms, true)?
                {
                    return Ok(Some(existing.id));
                }
                let (blob_ref, stored_size, format_tag) =
                    self.store.blobs().put_optimized_image(&png_bytes)?;
                let thumb_ref = self.store.blobs().put_image_thumbnail(&png_bytes).ok();

                let preview = format!("截图 {width}×{height} · {}", format_bytes(stored_size));
                let meta = json!({
                    "width": width,
                    "height": height,
                    "format": format_tag,
                    "original_bytes": raw_size,
                });

                NewClipRecord {
                    content_hash: hash,
                    kind: ClipKind::Image,
                    subtype: SmartSubtype::Plain,
                    detected_lang: None,
                    preview_text: preview,
                    search_text: format!("image {width}x{height}"),
                    pinyin_index: String::new(),
                    payload_inline: None,
                    blob_ref: Some(blob_ref),
                    thumb_ref,
                    meta_json: meta.to_string(),
                    source_app_name: event.source_app_name,
                    source_app_id: event.source_app_id,
                    byte_size: stored_size,
                    timestamp_ms: event.captured_at_ms,
                }
            }
            ClipboardPayload::Files { paths } => {
                if paths.is_empty() {
                    return Ok(None);
                }
                let joined = paths.join("\n");
                let serialized = serde_json::to_string(&paths)
                    .map_err(|err| ClipboardXError::Validation(err.to_string()))?;
                let hash = sha256_hex(serialized.as_bytes());
                let first_name = Path::new(&paths[0])
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&paths[0]);
                let preview = if paths.len() == 1 {
                    first_name.to_owned()
                } else {
                    format!("{} 个文件 · {first_name}", paths.len())
                };
                let indexed_text = truncate_utf8_bytes(&joined, SEARCH_TEXT_INDEX_LIMIT_BYTES);
                let pinyin_idx = build_pinyin_index(indexed_text);
                let meta = json!({ "file_count": paths.len(), "paths": paths });

                NewClipRecord {
                    content_hash: hash,
                    kind: ClipKind::Files,
                    subtype: SmartSubtype::Plain,
                    detected_lang: None,
                    preview_text: preview,
                    search_text: indexed_text.to_owned(),
                    pinyin_index: pinyin_idx,
                    payload_inline: Some(serialized),
                    blob_ref: None,
                    thumb_ref: None,
                    meta_json: meta.to_string(),
                    source_app_name: event.source_app_name,
                    source_app_id: event.source_app_id,
                    byte_size: 0,
                    timestamp_ms: event.captured_at_ms,
                }
            }
        };

        // Sanitize preview text (removes U+FFFC, BiDi overrides, invisible controls; folds whitespace)
        // while keeping `payload_inline` and `blob_ref` completely lossless.
        record.preview_text = sanitize_preview_text(&record.preview_text);
        let id = self.store.upsert_item(&record)?;
        Ok(Some(id))
    }

    pub fn query_summaries(
        &self,
        tab: FilterTab,
        group_id: Option<GroupId>,
        query: &str,
        hide_favorites_in_all: bool,
        limit: usize,
    ) -> Result<Vec<ClipSummary>, ClipboardXError> {
        self.query_summaries_with_context(tab, group_id, query, hide_favorites_in_all, None, limit)
    }

    /// Queries and ranks history summaries with optional foreground application context
    /// (`active_app`) for gentle contextual frecency fusion.
    pub fn query_summaries_with_context(
        &self,
        tab: FilterTab,
        group_id: Option<GroupId>,
        query: &str,
        hide_favorites_in_all: bool,
        active_app: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ClipSummary>, ClipboardXError> {
        let parsed = parse_query(query);
        let effective_tab = if tab == FilterTab::All {
            parsed.type_filter.unwrap_or(FilterTab::All)
        } else {
            tab
        };

        // When regex or app filters are present, pull a broader candidate slice for local evaluation.
        let sql_query = if parsed.regex_pattern.is_some() || parsed.app_filter.is_some() {
            ""
        } else {
            &parsed.free_text
        };

        let candidate_limit = if parsed.regex_pattern.is_some() || parsed.app_filter.is_some() {
            (limit.saturating_mul(4)).clamp(160, 400)
        } else {
            (limit.saturating_mul(2)).max(limit)
        };

        let exclude_favorites = hide_favorites_in_all
            && effective_tab == FilterTab::All
            && group_id.is_none()
            && !parsed.has_filters();

        // Empty-search fast path: skip decrypting and allocating `search_text` and `pinyin_index`.
        if parsed.free_text.is_empty()
            && parsed.regex_pattern.is_none()
            && parsed.app_filter.is_none()
        {
            return Ok(self.store.query_summary_rows_only(
                effective_tab,
                group_id,
                exclude_favorites,
                limit,
            )?);
        }

        let candidates = self.store.query_search_candidates(
            effective_tab,
            group_id,
            sql_query,
            exclude_favorites,
            candidate_limit,
        )?;
        let sys_now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let max_cand_ts = candidates
            .iter()
            .map(|c| {
                c.last_pasted_at_ms
                    .unwrap_or(c.summary.updated_at_ms)
                    .max(c.summary.updated_at_ms)
            })
            .max()
            .unwrap_or(sys_now_ms);
        let ranked = filter_and_rank_candidates_with_context(
            candidates,
            &parsed,
            SearchContext {
                active_app,
                now_ms: sys_now_ms.max(max_cand_ts),
            },
        );
        Ok(ranked.into_iter().take(limit).collect())
    }

    pub fn load_hot_candidates(
        &self,
        limit: usize,
    ) -> Result<Vec<SearchCandidate>, ClipboardXError> {
        Ok(self.store.load_hot_candidates(limit)?)
    }

    pub fn total_count(&self) -> Result<u64, ClipboardXError> {
        Ok(self.store.total_count()?)
    }

    pub fn get_item(&self, id: ClipItemId) -> Result<ClipItem, ClipboardXError> {
        Ok(self.store.get_item(id)?)
    }

    pub fn toggle_pin(&self, id: ClipItemId) -> Result<bool, ClipboardXError> {
        Ok(self.store.toggle_pin(id)?)
    }

    pub fn pin_item(&self, id: ClipItemId) -> Result<i64, ClipboardXError> {
        Ok(self.store.pin_item(id)?)
    }

    pub fn unpin_item(&self, id: ClipItemId) -> Result<bool, ClipboardXError> {
        Ok(self.store.unpin_item(id)?)
    }

    pub fn move_pinned_item(
        &self,
        id: ClipItemId,
        direction: PinMoveDirection,
    ) -> Result<Option<i64>, ClipboardXError> {
        Ok(self.store.move_pinned_item(id, direction)?)
    }

    pub fn move_pinned_to(
        &self,
        id: ClipItemId,
        target_index: usize,
    ) -> Result<Option<i64>, ClipboardXError> {
        Ok(self.store.move_pinned_to(id, target_index)?)
    }

    pub fn list_pinned_ids(&self) -> Result<Vec<ClipItemId>, ClipboardXError> {
        Ok(self.store.list_pinned_ids()?)
    }

    pub fn record_paste_usage(
        &self,
        id: ClipItemId,
        target_app_name: Option<&str>,
        move_to_top: bool,
    ) -> Result<bool, ClipboardXError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Ok(self
            .store
            .record_paste_usage(id, target_app_name, now_ms, move_to_top)?)
    }

    pub fn shrink_memory(&self) {
        self.store.shrink_memory();
    }

    pub fn reclaim_disk_space(&self) -> Result<(), ClipboardXError> {
        Ok(self.store.reclaim_disk_space()?)
    }

    pub fn checkpoint_wal_passive(&self) {
        self.store.checkpoint_wal_passive();
    }

    /// Auto-burns detected OTP codes older than `ttl_seconds` (`0` = disabled).
    pub fn purge_expired_otp(&self, ttl_seconds: u32) -> Result<usize, ClipboardXError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.purge_expired_otp_at(ttl_seconds, now_ms)
    }

    /// Deterministic timestamp variant of [`Self::purge_expired_otp`] for unit and integration testing.
    pub fn purge_expired_otp_at(
        &self,
        ttl_seconds: u32,
        now_ms: i64,
    ) -> Result<usize, ClipboardXError> {
        if ttl_seconds == 0 {
            return Ok(0);
        }
        let cutoff_ms = now_ms.saturating_sub(i64::from(ttl_seconds) * 1_000);
        Ok(self.store.purge_expired_otp(cutoff_ms)?)
    }

    pub fn update_alias(&self, id: ClipItemId, alias: &str) -> Result<(), ClipboardXError> {
        Ok(self.store.update_alias(id, alias.trim())?)
    }

    /// Updates an existing text item's content in place, recomputing subtype, preview
    /// (with sensitive credential masking enabled by default), pinyin index, and FTS5 content.
    pub fn update_item_text(
        &self,
        id: ClipItemId,
        new_text: &str,
    ) -> Result<ClipItemId, ClipboardXError> {
        self.update_item_text_with_options(id, new_text, true)
    }

    /// Updates an existing text item's content in place with explicit `mask_sensitive_preview` control.
    pub fn update_item_text_with_options(
        &self,
        id: ClipItemId,
        new_text: &str,
        mask_sensitive_preview: bool,
    ) -> Result<ClipItemId, ClipboardXError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let rec = self.build_text_record(
            new_text,
            Some("ClipboardX".to_owned()),
            now_ms,
            mask_sensitive_preview,
        )?;
        Ok(self.store.update_text_record(id, &rec)?)
    }

    /// Inserts a newly edited text entry as a fresh history item, optionally preserving
    /// an alias and group assignment (with sensitive credential masking enabled by default).
    pub fn create_text_item(
        &self,
        text: &str,
        alias: &str,
        group_id: Option<GroupId>,
    ) -> Result<ClipItemId, ClipboardXError> {
        self.create_text_item_with_options(text, alias, group_id, true)
    }

    /// Inserts a newly edited text entry with explicit `mask_sensitive_preview` control.
    pub fn create_text_item_with_options(
        &self,
        text: &str,
        alias: &str,
        group_id: Option<GroupId>,
        mask_sensitive_preview: bool,
    ) -> Result<ClipItemId, ClipboardXError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let rec = self.build_text_record(
            text,
            Some("ClipboardX".to_owned()),
            now_ms,
            mask_sensitive_preview,
        )?;
        let id = self.store.upsert_item(&rec)?;
        if !alias.trim().is_empty() {
            let _ = self.store.update_alias(id, alias.trim());
        }
        if let Some(gid) = group_id {
            let _ = self.store.assign_group(id, Some(gid));
        }
        Ok(id)
    }

    fn build_text_record(
        &self,
        plain: &str,
        source_app_name: Option<String>,
        timestamp_ms: i64,
        mask_sensitive_preview: bool,
    ) -> Result<NewClipRecord, ClipboardXError> {
        let hash = sha256_hex(plain.as_bytes());
        let inspected = inspect_text(plain);
        let preview =
            if mask_sensitive_preview && let Some(sensitive) = &inspected.insights.sensitive {
                sanitize_preview_text(&sensitive.masked_preview)
            } else {
                truncate_preview(plain)
            };
        let indexed_text = truncate_utf8_bytes(plain, SEARCH_TEXT_INDEX_LIMIT_BYTES);
        let pinyin_idx = build_pinyin_index(indexed_text);
        let (payload_inline, blob_ref) = if plain.len() <= INLINE_TEXT_LIMIT_BYTES {
            (Some(plain.to_owned()), None)
        } else {
            let href = self.store.blobs().put_bytes(plain.as_bytes())?;
            (None, Some(href))
        };
        let mut meta = Map::new();
        meta.insert("chars".to_owned(), json!(plain.chars().count()));
        meta.insert("lines".to_owned(), json!(plain.lines().count().max(1)));
        meta.insert("color_hex".to_owned(), json!(inspected.color_hex));
        attach_semantic_meta(&mut meta, &inspected.insights);
        Ok(NewClipRecord {
            content_hash: hash,
            kind: ClipKind::Text,
            subtype: inspected.subtype,
            detected_lang: inspected.detected_lang,
            preview_text: preview,
            search_text: indexed_text.to_owned(),
            pinyin_index: pinyin_idx,
            payload_inline,
            blob_ref,
            thumb_ref: None,
            meta_json: Value::Object(meta).to_string(),
            source_app_name,
            source_app_id: None,
            byte_size: plain.len() as u64,
            timestamp_ms,
        })
    }

    pub fn update_ocr_text(&self, id: ClipItemId, ocr_text: &str) -> Result<(), ClipboardXError> {
        Ok(self.store.update_ocr_text(id, ocr_text)?)
    }

    pub fn delete_item(&self, id: ClipItemId) -> Result<(), ClipboardXError> {
        Ok(self.store.delete_item(id)?)
    }

    /// Captures a full [`ClipItem`] plus its encrypted CAS blob and thumbnail payloads (when
    /// within `max_blob_bytes`) immediately prior to deletion so an in-memory undo stack can
    /// restore it cleanly.
    pub fn capture_item_for_undo(
        &self,
        id: ClipItemId,
        max_blob_bytes: usize,
    ) -> Result<DeletedClipSnapshot, ClipboardXError> {
        let item = self.store.get_item(id)?;
        let blobs = self.store.blobs();
        let blob_bytes = item.blob_ref.as_deref().and_then(|hash| {
            let len = blobs.blob_file_len(hash);
            if len > 0 && len <= max_blob_bytes as u64 {
                blobs.get_bytes(hash).ok()
            } else {
                None
            }
        });
        let thumb_bytes = item.summary.thumb_ref.as_deref().and_then(|hash| {
            let len = blobs.blob_file_len(hash);
            if len > 0 && len <= max_blob_bytes as u64 {
                blobs.get_bytes(hash).ok()
            } else {
                None
            }
        });
        Ok(DeletedClipSnapshot {
            item,
            blob_bytes,
            thumb_bytes,
        })
    }

    /// Restores a previously deleted clip item (including alias, group, favorite and top-pin state,
    /// OCR text, timestamps, and captured CAS blob/thumbnail bytes) without modifying DB schema.
    pub fn restore_deleted_item(
        &self,
        snapshot: &DeletedClipSnapshot,
    ) -> Result<Option<ClipItemId>, ClipboardXError> {
        let item = &snapshot.item;
        let blobs = self.store.blobs();
        let blob_ref = if let Some(bytes) = snapshot.blob_bytes.as_deref() {
            Some(blobs.put_bytes(bytes)?)
        } else {
            item.blob_ref.clone()
        };
        let thumb_ref = if let Some(bytes) = snapshot.thumb_bytes.as_deref() {
            Some(blobs.put_bytes(bytes)?)
        } else {
            item.summary.thumb_ref.clone()
        };

        let valid_group_id = item.summary.group_id.filter(|gid| {
            self.store
                .list_groups()
                .ok()
                .is_some_and(|groups| groups.iter().any(|g| g.id == *gid))
        });

        let indexed_text = truncate_utf8_bytes(&item.full_text, SEARCH_TEXT_INDEX_LIMIT_BYTES);
        let pinyin_index = build_pinyin_index(indexed_text);
        let rec = NewClipRecord {
            content_hash: item.summary.content_hash.clone(),
            kind: item.summary.kind,
            subtype: item.summary.subtype,
            detected_lang: item.summary.detected_lang.clone(),
            preview_text: item.summary.preview_text.clone(),
            search_text: indexed_text.to_owned(),
            pinyin_index,
            payload_inline: item.payload_inline.clone(),
            blob_ref,
            thumb_ref,
            meta_json: item.summary.meta_json.clone(),
            source_app_name: item.summary.source_app_name.clone(),
            source_app_id: None,
            byte_size: item.summary.byte_size,
            timestamp_ms: item.summary.updated_at_ms,
        };
        let opts = ImportClipOptions {
            is_pinned: item.summary.is_pinned,
            pin_order: item.summary.pin_order,
            group_id: valid_group_id,
            alias: &item.summary.alias,
            ocr_text: &item.summary.ocr_text,
            created_at_ms: item.summary.created_at_ms,
        };
        let _ = self.store.import_item_with_options(&rec, &opts)?;

        let total = usize::try_from(self.store.total_count()?).unwrap_or(1024);
        let scan_limit = total.max(1024);
        let restored_id = self
            .store
            .query_summary_rows_only(FilterTab::All, None, false, scan_limit)?
            .into_iter()
            .find(|s| s.content_hash == item.summary.content_hash)
            .map(|s| s.id);
        Ok(restored_id)
    }

    pub fn list_groups(&self) -> Result<Vec<Group>, ClipboardXError> {
        Ok(self.store.list_groups()?)
    }

    pub fn create_group(&self, name: &str) -> Result<GroupId, ClipboardXError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Ok(self.store.create_group(name, now_ms)?)
    }

    pub fn delete_group(&self, id: GroupId) -> Result<(), ClipboardXError> {
        Ok(self.store.delete_group(id)?)
    }

    pub fn assign_group(
        &self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
    ) -> Result<(), ClipboardXError> {
        Ok(self.store.assign_group(item_id, group_id)?)
    }

    pub fn prune_retention(&self, policy: &RetentionPolicy) -> Result<usize, ClipboardXError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Ok(self.store.prune_retention(policy, now_ms)?)
    }

    pub fn clear_unpinned(&self) -> Result<usize, ClipboardXError> {
        Ok(self.store.clear_unpinned()?)
    }

    /// Loads and decrypts an image CAS blob (WebP or PNG), normalizing it to PNG bytes.
    pub fn load_blob_png_bytes(&self, blob_ref: &str) -> Result<Vec<u8>, ClipboardXError> {
        Ok(self.store.blobs().get_image_png_bytes(blob_ref)?)
    }

    /// Extracts plain-text representations for an ordered list of clip IDs and joins them with `separator`.
    pub fn load_merged_plain_text(
        &self,
        ids: &[ClipItemId],
        separator: &str,
    ) -> Result<String, ClipboardXError> {
        let mut segments = Vec::with_capacity(ids.len());
        for &id in ids {
            let Ok(item) = self.store.get_item(id) else {
                continue;
            };
            let text = match item.summary.kind {
                ClipKind::Text | ClipKind::RichText => {
                    match self.load_payload_for_paste(id, true) {
                        Ok(ClipboardPayload::Text { plain }) => plain,
                        _ => item.full_text,
                    }
                }
                ClipKind::Files => {
                    if let Some(raw) = item.payload_inline.as_deref()
                        && let Ok(paths) = serde_json::from_str::<Vec<String>>(raw)
                    {
                        paths.join("\n")
                    } else {
                        item.full_text
                    }
                }
                ClipKind::Image => item.summary.ocr_text.trim().to_owned(),
            };
            if !text.is_empty() {
                segments.push(text);
            }
        }
        Ok(merge_plain_texts_in_order(&segments, separator))
    }

    /// Reconstructs a [`ClipboardPayload`] ready for OS clipboard write-back.
    pub fn load_payload_for_paste(
        &self,
        id: ClipItemId,
        plain_text_only: bool,
    ) -> Result<ClipboardPayload, ClipboardXError> {
        let item = self.store.get_item(id)?;

        if plain_text_only {
            let plain = match item.summary.kind {
                ClipKind::Text => match (item.payload_inline, item.blob_ref) {
                    (Some(inline), _) => inline,
                    (None, Some(blob)) => {
                        let bytes = self.store.blobs().get_bytes(&blob)?;
                        String::from_utf8_lossy(&bytes).into_owned()
                    }
                    (None, None) => item.full_text,
                },
                ClipKind::RichText => {
                    let raw_json_opt = match (item.payload_inline, item.blob_ref) {
                        (Some(inline), _) => Some(inline),
                        (None, Some(blob)) => {
                            let bytes = self.store.blobs().get_bytes(&blob)?;
                            Some(String::from_utf8_lossy(&bytes).into_owned())
                        }
                        (None, None) => None,
                    };
                    raw_json_opt
                        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                        .and_then(|val| {
                            let stored_plain = val["plain"].as_str().unwrap_or("");
                            if !stored_plain.trim().is_empty() {
                                Some(stored_plain.to_owned())
                            } else {
                                val["html"]
                                    .as_str()
                                    .and_then(extract_visible_text_from_html)
                            }
                        })
                        .unwrap_or(item.full_text)
                }
                ClipKind::Image | ClipKind::Files => item.full_text,
            };
            return Ok(ClipboardPayload::Text { plain });
        }

        match item.summary.kind {
            ClipKind::Text => {
                let text = match (item.payload_inline, item.blob_ref) {
                    (Some(inline), _) => inline,
                    (None, Some(blob)) => {
                        let bytes = self.store.blobs().get_bytes(&blob)?;
                        String::from_utf8_lossy(&bytes).into_owned()
                    }
                    (None, None) => item.full_text,
                };
                Ok(ClipboardPayload::Text { plain: text })
            }
            ClipKind::RichText => {
                let raw_json = match (item.payload_inline, item.blob_ref) {
                    (Some(inline), _) => inline,
                    (None, Some(blob)) => {
                        let bytes = self.store.blobs().get_bytes(&blob)?;
                        String::from_utf8_lossy(&bytes).into_owned()
                    }
                    (None, None) => {
                        return Ok(ClipboardPayload::Text {
                            plain: item.full_text,
                        });
                    }
                };

                let val: serde_json::Value = serde_json::from_str(&raw_json)
                    .map_err(|err| ClipboardXError::Validation(err.to_string()))?;
                let html = val["html"].as_str().map(str::to_owned);
                let stored_plain = val["plain"].as_str().unwrap_or(&item.full_text);
                let plain = if !stored_plain.trim().is_empty() {
                    stored_plain.to_owned()
                } else {
                    html.as_deref()
                        .and_then(extract_visible_text_from_html)
                        .unwrap_or_else(|| stored_plain.to_owned())
                };
                Ok(ClipboardPayload::RichText {
                    plain,
                    html,
                    rtf: val["rtf"].as_str().map(str::to_owned),
                })
            }
            ClipKind::Image => {
                let blob = item.blob_ref.ok_or_else(|| {
                    ClipboardXError::Validation("missing image blob_ref".to_owned())
                })?;
                let png_bytes = self.load_blob_png_bytes(&blob)?;
                let meta: serde_json::Value =
                    serde_json::from_str(&item.summary.meta_json).unwrap_or_default();
                let width = meta["width"].as_u64().unwrap_or(0) as u32;
                let height = meta["height"].as_u64().unwrap_or(0) as u32;
                Ok(ClipboardPayload::Image {
                    png_bytes,
                    width,
                    height,
                })
            }
            ClipKind::Files => {
                let raw = item
                    .payload_inline
                    .ok_or_else(|| ClipboardXError::Validation("missing file paths".to_owned()))?;
                let paths: Vec<String> = serde_json::from_str(&raw)
                    .map_err(|err| ClipboardXError::Validation(err.to_string()))?;
                Ok(ClipboardPayload::Files { paths })
            }
        }
    }
}

fn attach_semantic_meta(meta: &mut Map<String, Value>, insights: &SemanticInsights) {
    if insights.is_empty() {
        return;
    }
    let tags: Vec<&'static str> = insights.tags.iter().map(|t| t.as_str()).collect();
    meta.insert("semantic_tags".to_owned(), json!(tags));
    if let Some(cron) = &insights.cron {
        meta.insert("cron_zh".to_owned(), json!(cron.zh_cn));
        meta.insert("cron_en".to_owned(), json!(cron.en_us));
    }
    if let Some(cleaned_url) = &insights.cleaned_url {
        meta.insert("cleaned_url".to_owned(), json!(cleaned_url));
        meta.insert(
            "stripped_tracking_params".to_owned(),
            json!(insights.stripped_tracking_params),
        );
    }
    if let Some(otp) = &insights.otp_code {
        meta.insert("is_otp".to_owned(), json!(true));
        meta.insert("otp_code".to_owned(), json!(otp));
    }
    if let Some(sensitive) = &insights.sensitive {
        meta.insert("is_sensitive".to_owned(), json!(true));
        meta.insert("sensitive_label".to_owned(), json!(sensitive.label));
        meta.insert("masked_preview".to_owned(), json!(sensitive.masked_preview));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::Arc;

    use cbx_storage_blob::BlobStore;
    use image::{ImageFormat, Rgba, RgbaImage};
    use zeroize::Zeroizing;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn temp_service_dir(label: &str) -> Result<PathBuf, std::io::Error> {
        let dir = std::env::temp_dir().join(format!(
            "cbx_service_unit_{label}_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    fn make_test_service(
        label: &str,
    ) -> Result<(PathBuf, ClipboardService), Box<dyn std::error::Error>> {
        let dir = temp_service_dir(label)?;
        let key_hex = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
        let blobs = BlobStore::new(dir.join("blobs"), Zeroizing::new([0x44; 32]))?;
        let store = HistoryStore::open(&dir.join("history.db"), key_hex, Arc::new(blobs))?;
        Ok((dir, ClipboardService::new(store)))
    }

    fn make_png(w: u32, h: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut img = RgbaImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]);
        }
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
        Ok(out)
    }

    #[test]
    fn sanitize_preview_text_strips_fffc_bidi_and_controls_while_preserving_payload() -> TestResult
    {
        let dirty = "Alpha\u{FFFC}\u{202E}exe.txt\u{202C}\u{2066}iso\u{2069}\u{200E}\u{200F}\u{061C}\u{0007}\r\n\t  Beta";
        let sanitized = sanitize_preview_text(dirty);
        assert_eq!(sanitized, "Alphaexe.txtiso Beta");
        assert!(!sanitized.contains('\u{FFFC}'));
        assert!(!sanitized.contains('\u{202E}'));
        assert!(!sanitized.contains('\u{2066}'));
        assert!(!sanitized.contains('\u{200E}'));
        assert!(!sanitized.contains('\u{061C}'));
        assert!(!sanitized.contains('\u{0007}'));

        let (dir, svc) = make_test_service("sanitize_preserve")?;
        let cfg = AppConfig::default();
        let id = svc
            .ingest_event(
                CapturedClipboardEvent {
                    payload: ClipboardPayload::Text {
                        plain: dirty.to_owned(),
                    },
                    source_app_name: Some("Editor".to_owned()),
                    source_app_id: None,
                    captured_at_ms: 1000,
                },
                &cfg,
            )?
            .ok_or("expected ingested item")?;
        let item = svc.get_item(id)?;
        assert_eq!(item.summary.preview_text, "Alphaexe.txtiso Beta");
        assert_eq!(item.payload_inline.as_deref(), Some(dirty));
        assert_eq!(
            svc.load_payload_for_paste(id, false)?,
            ClipboardPayload::Text {
                plain: dirty.to_owned()
            }
        );

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn build_text_record_masks_sensitive_preview_consistent_with_ingest() -> TestResult {
        let (dir, svc) = make_test_service("mask_build_text")?;
        let secret = "ghp_AbCdEfGhIjKlMnOpQrStUvWxYz1234567890";

        let created_id = svc.create_text_item(secret, "", None)?;
        let created = svc.get_item(created_id)?;
        assert!(created.summary.preview_text.contains("••••"));
        assert!(!created.summary.preview_text.contains("IjKlMn"));
        assert_eq!(created.payload_inline.as_deref(), Some(secret));

        let plain_id = svc.create_text_item("ordinary note", "", None)?;
        let updated_id =
            svc.update_item_text(plain_id, "sk-ant-api03-AbCdEf1234567890XyZ98765432")?;
        let updated = svc.get_item(updated_id)?;
        assert!(updated.summary.preview_text.contains("••••"));
        assert!(!updated.summary.preview_text.contains("1234567890"));

        // Explicit mask_sensitive_preview = false preserves raw preview when opted out.
        let unmasked_id = svc.create_text_item_with_options(
            "gho_ZyXwVuTsRqPoNmLkJiHgFeDcBa9876543210",
            "",
            None,
            false,
        )?;
        let unmasked = svc.get_item(unmasked_id)?;
        assert_eq!(
            unmasked.summary.preview_text,
            "gho_ZyXwVuTsRqPoNmLkJiHgFeDcBa9876543210"
        );

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn duplicate_image_ingest_hits_fast_path_without_regenerating_thumbnail() -> TestResult {
        let (dir, svc) = make_test_service("dup_img_fastpath")?;
        let cfg = AppConfig::default();
        let png = make_png(32, 24)?;

        let id1 = svc
            .ingest_event(
                CapturedClipboardEvent {
                    payload: ClipboardPayload::Image {
                        png_bytes: png.clone(),
                        width: 32,
                        height: 24,
                    },
                    source_app_name: Some("SnippingTool".to_owned()),
                    source_app_id: None,
                    captured_at_ms: 10_000,
                },
                &cfg,
            )?
            .ok_or("expected first image item")?;

        let first_item = svc.get_item(id1)?;
        let thumb_hash = first_item
            .summary
            .thumb_ref
            .clone()
            .ok_or("expected thumb_ref on first image")?;
        let thumb_path = dir
            .join("blobs")
            .join(&thumb_hash[..2])
            .join(format!("{thumb_hash}.enc"));
        assert!(thumb_path.exists());

        // Remove thumbnail file as a probe: if the second ingest takes the hash fast path,
        // it never re-decodes the PNG or recreates the thumbnail blob.
        fs::remove_file(&thumb_path)?;
        assert!(!thumb_path.exists());

        let id2 = svc
            .ingest_event(
                CapturedClipboardEvent {
                    payload: ClipboardPayload::Image {
                        png_bytes: png,
                        width: 32,
                        height: 24,
                    },
                    source_app_name: Some("SnippingTool".to_owned()),
                    source_app_id: None,
                    captured_at_ms: 20_000,
                },
                &cfg,
            )?
            .ok_or("expected second image item")?;

        assert_eq!(id1, id2);
        assert!(
            !thumb_path.exists(),
            "duplicate image ingest must skip decoding and thumbnail regeneration"
        );
        let second_item = svc.get_item(id2)?;
        assert_eq!(second_item.summary.use_count, 2);
        assert_eq!(second_item.summary.updated_at_ms, 20_000);

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn large_text_and_richtext_cap_search_index_at_64kib_but_paste_plain_losslessly() -> TestResult
    {
        let (dir, svc) = make_test_service("large_64k_lossless")?;
        let cfg = AppConfig::default();

        // Build > 64 KiB multibyte UTF-8 text so byte 65536 lands inside a 3-byte Han character.
        let mut huge_text = "剪".repeat(25_000);
        huge_text.push_str("::TAIL_SENTINEL_TEXT_END");
        assert!(huge_text.len() > SEARCH_TEXT_INDEX_LIMIT_BYTES);

        let text_id = svc
            .ingest_event(
                CapturedClipboardEvent {
                    payload: ClipboardPayload::Text {
                        plain: huge_text.clone(),
                    },
                    source_app_name: Some("Editor".to_owned()),
                    source_app_id: None,
                    captured_at_ms: 1_000,
                },
                &cfg,
            )?
            .ok_or("expected large text item")?;

        let stored_text = svc.get_item(text_id)?;
        assert!(stored_text.full_text.len() <= SEARCH_TEXT_INDEX_LIMIT_BYTES);
        assert!(stored_text.blob_ref.is_some());
        assert!(stored_text.payload_inline.is_none());

        // Plain-text paste must reconstruct the lossless full text from encrypted CAS blob.
        let pasted_plain = svc.load_payload_for_paste(text_id, true)?;
        assert_eq!(
            pasted_plain,
            ClipboardPayload::Text {
                plain: huge_text.clone()
            }
        );

        // Large RichText (> 64 KiB) must also paste lossless plain text via `plain_text_only`.
        let mut huge_rich_plain = "富".repeat(25_000);
        huge_rich_plain.push_str("::TAIL_SENTINEL_RICH_END");
        let rich_id = svc
            .ingest_event(
                CapturedClipboardEvent {
                    payload: ClipboardPayload::RichText {
                        plain: huge_rich_plain.clone(),
                        html: Some("<p>rich</p>".to_owned()),
                        rtf: None,
                    },
                    source_app_name: Some("Browser".to_owned()),
                    source_app_id: None,
                    captured_at_ms: 2_000,
                },
                &cfg,
            )?
            .ok_or("expected large rich item")?;

        let stored_rich = svc.get_item(rich_id)?;
        assert!(stored_rich.full_text.len() <= SEARCH_TEXT_INDEX_LIMIT_BYTES);
        assert!(stored_rich.blob_ref.is_some());
        assert_eq!(
            svc.load_payload_for_paste(rich_id, true)?,
            ClipboardPayload::Text {
                plain: huge_rich_plain
            }
        );

        // Empty-search fast path returns both summaries cleanly in updated_at DESC order.
        let summaries = svc.query_summaries(FilterTab::All, None, "", true, 10)?;
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].id, rich_id);
        assert_eq!(summaries[1].id, text_id);

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn capture_and_restore_deleted_item_preserves_metadata_group_pins_and_blobs() -> TestResult {
        let (dir, svc) = make_test_service("undo_restore_lossless")?;
        let cfg = AppConfig::default();

        let gid = svc.create_group("Work")?;
        let huge_text = "Undo lossless blob ".repeat(5_000);
        assert!(huge_text.len() > INLINE_TEXT_LIMIT_BYTES);

        let orig_id = svc
            .ingest_event(
                CapturedClipboardEvent {
                    payload: ClipboardPayload::Text {
                        plain: huge_text.clone(),
                    },
                    source_app_name: Some("Notes".to_owned()),
                    source_app_id: None,
                    captured_at_ms: 5_000,
                },
                &cfg,
            )?
            .ok_or("expected ingested clip")?;
        svc.update_alias(orig_id, "Important Note")?;
        svc.assign_group(orig_id, Some(gid))?;
        svc.toggle_pin(orig_id)?;
        svc.pin_item(orig_id)?;

        let snapshot = svc.capture_item_for_undo(orig_id, 16 * 1024 * 1024)?;
        assert!(snapshot.blob_bytes.is_some());
        svc.delete_item(orig_id)?;
        assert!(svc.get_item(orig_id).is_err());

        let restored_id = svc
            .restore_deleted_item(&snapshot)?
            .ok_or("expected restored clip id")?;
        let restored = svc.get_item(restored_id)?;
        assert_eq!(restored.summary.alias, "Important Note");
        assert_eq!(restored.summary.group_id, Some(gid));
        assert!(restored.summary.is_pinned);
        assert!(restored.summary.is_top_pinned());
        assert_eq!(
            svc.load_payload_for_paste(restored_id, true)?,
            ClipboardPayload::Text { plain: huge_text }
        );

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn load_blob_png_bytes_reads_ingested_image_and_rejects_missing_ref() -> TestResult {
        let (dir, svc) = make_test_service("load_blob_png_bytes")?;
        let cfg = AppConfig::default();
        let png = make_png(24, 16)?;

        let id = svc
            .ingest_event(
                CapturedClipboardEvent {
                    payload: ClipboardPayload::Image {
                        png_bytes: png,
                        width: 24,
                        height: 16,
                    },
                    source_app_name: Some("SnippingTool".to_owned()),
                    source_app_id: None,
                    captured_at_ms: 42_000,
                },
                &cfg,
            )?
            .ok_or("expected ingested image item")?;

        let item = svc.get_item(id)?;
        let blob_ref = item.blob_ref.as_deref().ok_or("expected image blob_ref")?;
        let loaded = svc.load_blob_png_bytes(blob_ref)?;
        assert!(loaded.starts_with(b"\x89PNG\r\n\x1a\n"));

        let decoded = image::load_from_memory(&loaded)?;
        assert_eq!(decoded.width(), 24);
        assert_eq!(decoded.height(), 16);

        assert!(svc.load_blob_png_bytes("nonexistent-blob-ref").is_err());

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn html_only_rich_text_event_backfills_preview_search_and_plain_paste() -> TestResult {
        let (dir, svc) = make_test_service("html_only_backfill")?;
        let cfg = AppConfig::default();

        let id = svc
            .ingest_event(
                CapturedClipboardEvent {
                    payload: ClipboardPayload::RichText {
                        plain: String::new(),
                        html: Some("<p>飞书文档 <b>纯 HTML 片段</b></p>".to_owned()),
                        rtf: None,
                    },
                    source_app_name: Some("Feishu".to_owned()),
                    source_app_id: None,
                    captured_at_ms: 88_000,
                },
                &cfg,
            )?
            .ok_or("expected ingested RichText item")?;

        let item = svc.get_item(id)?;
        assert_eq!(item.summary.preview_text, "飞书文档 纯 HTML 片段");
        let hits = svc.query_summaries(FilterTab::All, None, "feishuwen", false, 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id);

        assert_eq!(
            svc.load_payload_for_paste(id, true)?,
            ClipboardPayload::Text {
                plain: "飞书文档 纯 HTML 片段".to_owned()
            }
        );

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }
}
