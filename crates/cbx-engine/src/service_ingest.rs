//! Clipboard ingestion pipeline orchestrating fast image deduplication, unified record
//! building, short-window progressive same-plain rich-format merging, and SHA-256 deduplication.

use cbx_model::{AppConfig, CapturedClipboardEvent, ClipItemId, ClipboardPayload, ClipboardXError};
use cbx_storage::{SAME_PLAIN_MERGE_WINDOW_MS, sha256_hex};

use crate::ingest_coalesce::IngestEventOutcome;
use crate::record_builder::{ClipBuildRequest, build_clip_record};
use crate::service::ClipboardService;

impl ClipboardService {
    /// Ingests a captured clipboard event, enforcing size guards, bulkhead-isolated smart
    /// inspection, pinyin indexing, CAS blob staging for large canonical/native formats,
    /// short-window progressive same-plain rich-format merging, and SHA-256 deduplication.
    pub fn ingest_event(
        &self,
        event: CapturedClipboardEvent,
        config: &AppConfig,
    ) -> Result<Option<ClipItemId>, ClipboardXError> {
        Ok(self
            .ingest_event_detailed(event, config, None)?
            .map(|out| out.id))
    }

    /// Detailed variant of [`Self::ingest_event`] returning whether the resulting item was newly
    /// created (`was_newly_created`) alongside its untrimmed plain-text SHA-256 digest so
    /// [`crate::CoreEngine`] can detect and retract `<= 300ms` transient clipboard borrows.
    pub fn ingest_event_detailed(
        &self,
        event: CapturedClipboardEvent,
        config: &AppConfig,
        revert_plain_target: Option<(ClipItemId, &str)>,
    ) -> Result<Option<IngestEventOutcome>, ClipboardXError> {
        let CapturedClipboardEvent {
            payload,
            native_formats,
            source_app_name,
            source_app_id,
            source_window_title,
            captured_at_ms,
        } = event;

        // Fast path for duplicate screenshots without extra native formats: avoid image
        // re-decoding and thumbnail regeneration when the SHA-256 hash is already stored.
        if native_formats.is_empty()
            && let ClipboardPayload::Image { ref png_bytes, .. } = payload
        {
            let raw_size = png_bytes.len() as u64;
            if raw_size == 0 || raw_size > config.portable.retention.max_item_bytes {
                return Ok(None);
            }
            let hash = sha256_hex(png_bytes);
            if let Some(existing) =
                self.store()
                    .touch_if_content_hash_exists(&hash, captured_at_ms, true)?
            {
                return Ok(Some(IngestEventOutcome {
                    id: existing.id,
                    was_newly_created: false,
                    plain_sha256: None,
                    captured_at_ms,
                }));
            }
        }

        let Some(built) = build_clip_record(
            self.store().blobs().as_ref(),
            ClipBuildRequest {
                payload,
                native_formats,
                source_app_name,
                source_app_id,
                source_window_title: source_window_title.as_deref(),
                timestamp_ms: captured_at_ms,
                max_item_bytes: Some(config.portable.retention.max_item_bytes),
                mask_sensitive_title: config.portable.mask_sensitive_preview,
                optimize_images: true,
            },
        )?
        else {
            return Ok(None);
        };

        if let (Some((revert_id, expected_plain_hash)), Some(actual_plain), Some(actual_hash)) = (
            revert_plain_target,
            built.exact_plain_for_merge.as_deref(),
            built.plain_sha256.as_deref(),
        ) && actual_hash == expected_plain_hash
            && self.store().try_merge_into_active_item_by_exact_plain(
                revert_id,
                actual_plain,
                &built.record,
            )?
        {
            return Ok(Some(IngestEventOutcome {
                id: revert_id,
                was_newly_created: false,
                plain_sha256: built.plain_sha256,
                captured_at_ms,
            }));
        }

        let write_out = self.store().ingest_record(
            &built.record,
            built.exact_plain_for_merge.as_deref(),
            SAME_PLAIN_MERGE_WINDOW_MS,
        )?;
        Ok(Some(IngestEventOutcome {
            id: write_out.id,
            was_newly_created: write_out.was_newly_created,
            plain_sha256: built.plain_sha256,
            captured_at_ms,
        }))
    }
}
