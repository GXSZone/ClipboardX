//! Unified [`NewClipRecord`] builder shared across live clipboard ingestion, manual item
//! creation/editing, and Ditto database migration.
//!
//! Guarantees identical content hashing, preview sanitization, semantic inspection, pinyin
//! indexing, CAS blob staging, and `1:N` canonical + native `item_formats` generation across
//! every entry path so large rich-text payloads never lose HTML/RTF representations.

use std::path::Path;

use cbx_domain::NewFormatRecord;
use cbx_domain::{
    BlobStorePort, CANONICAL_MIME_IMAGE_PNG, CANONICAL_MIME_TEXT_HTML, CANONICAL_MIME_TEXT_PLAIN,
    CANONICAL_MIME_TEXT_RTF, CANONICAL_MIME_URI_LIST, CapturedNativeFormat, ClipKind,
    ClipboardPayload, ClipboardXError, MAX_SINGLE_NATIVE_FORMAT_BYTES,
    MAX_TOTAL_NATIVE_BATCH_BYTES, SemanticInsights, SmartSubtype, extract_visible_text_from_html,
};
use cbx_storage::{NewClipRecord, sha256_hex};
use serde_json::{Map, Value, json};

use crate::clip_ops::INLINE_TEXT_LIMIT_BYTES;
use cbx_content::inspector::inspect_text;
use cbx_content::isolation_bulkhead::run_isolated_parser;
use cbx_content::pinyin_index::build_pinyin_index;
use cbx_content::text_hygiene::{
    SEARCH_TEXT_INDEX_LIMIT_BYTES, attach_source_window_title_meta, format_bytes,
    sanitize_preview_text, truncate_preview, truncate_utf8_bytes,
};

/// Input descriptor for constructing a normalized [`NewClipRecord`].
pub(crate) struct ClipBuildRequest<'a> {
    pub(crate) payload: ClipboardPayload,
    pub(crate) native_formats: Vec<CapturedNativeFormat>,
    pub(crate) source_app_name: Option<String>,
    pub(crate) source_app_id: Option<String>,
    pub(crate) source_window_title: Option<&'a str>,
    pub(crate) timestamp_ms: i64,
    pub(crate) max_item_bytes: Option<u64>,
    pub(crate) mask_sensitive_title: bool,
    pub(crate) optimize_images: bool,
}

/// Output produced by [`build_clip_record`], including plain-text metadata needed for
/// short-window progressive same-plain rich-format merging and transient borrow retraction.
pub(crate) struct BuiltClipRecord {
    pub(crate) record: NewClipRecord,
    pub(crate) plain_sha256: Option<String>,
    pub(crate) exact_plain_for_merge: Option<String>,
}

/// Built clip record plus plain-text hashes used for progressive same-plain merges.
type BuiltClipParts = (NewClipRecord, Option<String>, Option<String>);

/// Stages a single canonical MIME representation either inline (`<= 64 KiB`) or in CAS blobs.
pub(crate) fn stage_canonical_bytes(
    blobs: &dyn BlobStorePort,
    mime: &str,
    bytes: &[u8],
) -> Result<NewFormatRecord, ClipboardXError> {
    if bytes.len() <= INLINE_TEXT_LIMIT_BYTES {
        Ok(NewFormatRecord::canonical_inline(mime, bytes.to_vec()))
    } else {
        let hash = blobs.put_bytes(bytes)?;
        Ok(NewFormatRecord::canonical_blob(
            mime,
            hash,
            bytes.len() as u64,
        ))
    }
}

/// Stages bounded OS-native clipboard representations (`<= MAX_TOTAL_NATIVE_BATCH_BYTES`).
pub(crate) fn stage_native_formats(
    blobs: &dyn BlobStorePort,
    native_formats: Vec<CapturedNativeFormat>,
) -> Result<Vec<NewFormatRecord>, ClipboardXError> {
    if native_formats.is_empty() {
        return Ok(Vec::new());
    }
    let mut staged = Vec::with_capacity(native_formats.len());
    let mut cumulative_bytes = 0usize;

    for nf in native_formats {
        let name = nf.format_name.trim();
        let len = nf.bytes.len();
        if name.is_empty() || len == 0 || len > MAX_SINGLE_NATIVE_FORMAT_BYTES {
            continue;
        }
        let Some(next_total) = cumulative_bytes.checked_add(len) else {
            break;
        };
        if next_total > MAX_TOTAL_NATIVE_BATCH_BYTES {
            break;
        }
        cumulative_bytes = next_total;

        if len <= INLINE_TEXT_LIMIT_BYTES {
            staged.push(NewFormatRecord::native_inline(
                nf.os_kind,
                name.to_owned(),
                nf.bytes,
            ));
        } else {
            let hash = blobs.put_bytes(&nf.bytes)?;
            staged.push(NewFormatRecord::native_blob(
                nf.os_kind,
                name.to_owned(),
                hash,
                len as u64,
            ));
        }
    }
    Ok(staged)
}

/// Attaches structured semantic inspection insights to a clip's `meta_json` object.
pub(crate) fn attach_semantic_meta(meta: &mut Map<String, Value>, insights: &SemanticInsights) {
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
    }
}

/// Builds a normalized plain-text [`NewClipRecord`] for direct manual creation or in-place editing.
pub(crate) fn build_plain_text_record(
    blobs: &dyn BlobStorePort,
    plain: &str,
    source_app_name: Option<String>,
    timestamp_ms: i64,
) -> Result<NewClipRecord, ClipboardXError> {
    let hash = sha256_hex(plain.as_bytes());
    let inspected = run_isolated_parser("build_text_inspector", || inspect_text(plain))?;
    let preview = sanitize_preview_text(&truncate_preview(plain));
    let indexed_text = truncate_utf8_bytes(plain, SEARCH_TEXT_INDEX_LIMIT_BYTES);
    let pinyin_idx = build_pinyin_index(indexed_text);
    let byte_size = plain.len() as u64;
    let canonical_fmt = stage_canonical_bytes(blobs, CANONICAL_MIME_TEXT_PLAIN, plain.as_bytes())?;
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
        thumb_ref: None,
        meta_json: Value::Object(meta).to_string(),
        source_app_name,
        source_app_id: None,
        byte_size,
        timestamp_ms,
        formats: vec![canonical_fmt],
    })
}

/// Builds a canonical, sanitized [`NewClipRecord`] with full `item_formats` staging from any
/// [`ClipboardPayload`]. Returns `Ok(None)` when the payload is empty or exceeds `max_item_bytes`.
pub(crate) fn build_clip_record(
    blobs: &dyn BlobStorePort,
    req: ClipBuildRequest<'_>,
) -> Result<Option<BuiltClipRecord>, ClipboardXError> {
    let ClipBuildRequest {
        payload,
        native_formats,
        source_app_name,
        source_app_id,
        source_window_title,
        timestamp_ms,
        max_item_bytes,
        mask_sensitive_title,
        optimize_images,
    } = req;
    let src_app = source_app_name.as_deref();

    let (mut record, plain_sha256, exact_plain_for_merge) = match payload {
        ClipboardPayload::Text { plain } => {
            let Some(built) = build_text_clip_record(
                blobs,
                plain,
                native_formats,
                source_app_name,
                source_app_id,
                source_window_title,
                timestamp_ms,
                max_item_bytes,
                mask_sensitive_title,
            )?
            else {
                return Ok(None);
            };
            built
        }
        ClipboardPayload::RichText { plain, html, rtf } => {
            let plain = if plain.trim().is_empty() {
                if let Some(ref raw_html) = html {
                    run_isolated_parser("ingest_html_visible_text", || {
                        extract_visible_text_from_html(raw_html)
                    })?
                    .unwrap_or(plain)
                } else {
                    plain
                }
            } else {
                plain
            };
            if plain.trim().is_empty() && html.is_none() && rtf.is_none() {
                return Ok(None);
            }
            let serialized = json!({ "plain": plain, "html": html, "rtf": rtf }).to_string();
            let byte_size = serialized.len() as u64;
            if max_item_bytes.is_some_and(|cap| byte_size > cap) {
                return Ok(None);
            }

            let plain_sha = (!plain.is_empty()).then(|| sha256_hex(plain.as_bytes()));
            let exact_plain = (!plain.is_empty()).then(|| plain.clone());

            let hash = sha256_hex(serialized.as_bytes());
            let inspected =
                run_isolated_parser("ingest_richtext_inspector", || inspect_text(&plain))?;
            let preview = truncate_preview(&plain);
            let indexed_text = truncate_utf8_bytes(&plain, SEARCH_TEXT_INDEX_LIMIT_BYTES);
            let pinyin_idx = build_pinyin_index(indexed_text);

            let mut formats = Vec::with_capacity(3 + native_formats.len());
            formats.push(stage_canonical_bytes(
                blobs,
                CANONICAL_MIME_TEXT_PLAIN,
                plain.as_bytes(),
            )?);
            if let Some(ref h) = html
                && !h.is_empty()
            {
                formats.push(stage_canonical_bytes(
                    blobs,
                    CANONICAL_MIME_TEXT_HTML,
                    h.as_bytes(),
                )?);
            }
            if let Some(ref r) = rtf
                && !r.is_empty()
            {
                formats.push(stage_canonical_bytes(
                    blobs,
                    CANONICAL_MIME_TEXT_RTF,
                    r.as_bytes(),
                )?);
            }
            formats.extend(stage_native_formats(blobs, native_formats)?);

            let mut meta = Map::new();
            meta.insert("chars".to_owned(), json!(plain.chars().count()));
            meta.insert("lines".to_owned(), json!(plain.lines().count().max(1)));
            meta.insert("has_html".to_owned(), json!(html.is_some()));
            meta.insert("has_rtf".to_owned(), json!(rtf.is_some()));
            attach_semantic_meta(&mut meta, &inspected.insights);
            let mask_title = mask_sensitive_title && inspected.insights.sensitive.is_some();
            attach_source_window_title_meta(&mut meta, source_window_title, src_app, mask_title);

            let rec = NewClipRecord {
                content_hash: hash,
                kind: ClipKind::RichText,
                subtype: inspected.subtype,
                detected_lang: inspected.detected_lang,
                preview_text: preview,
                search_text: indexed_text.to_owned(),
                pinyin_index: pinyin_idx,
                thumb_ref: None,
                meta_json: Value::Object(meta).to_string(),
                source_app_name,
                source_app_id,
                byte_size,
                timestamp_ms,
                formats,
            };
            (rec, plain_sha, exact_plain)
        }
        ClipboardPayload::Image {
            png_bytes,
            width,
            height,
        } => {
            let Some(built) = build_image_clip_record(
                blobs,
                png_bytes,
                width,
                height,
                native_formats,
                source_app_name,
                source_app_id,
                source_window_title,
                timestamp_ms,
                max_item_bytes,
                optimize_images,
            )?
            else {
                return Ok(None);
            };
            built
        }
        ClipboardPayload::Files { paths } => {
            let Some(built) = build_files_record(
                blobs,
                paths,
                native_formats,
                source_app_name,
                source_app_id,
                source_window_title,
                timestamp_ms,
            )?
            else {
                return Ok(None);
            };
            built
        }
    };

    record.preview_text = sanitize_preview_text(&record.preview_text);
    Ok(Some(BuiltClipRecord {
        record,
        plain_sha256,
        exact_plain_for_merge,
    }))
}

#[expect(
    clippy::too_many_arguments,
    reason = "stages the image payload builder inputs for one clipboard ingestion"
)]
fn build_image_clip_record(
    blobs: &dyn BlobStorePort,
    png_bytes: Vec<u8>,
    width: u32,
    height: u32,
    native_formats: Vec<CapturedNativeFormat>,
    source_app_name: Option<String>,
    source_app_id: Option<String>,
    source_window_title: Option<&str>,
    timestamp_ms: i64,
    max_item_bytes: Option<u64>,
    optimize_images: bool,
) -> Result<Option<BuiltClipParts>, ClipboardXError> {
    let src_app = source_app_name.as_deref();
    let raw_size = png_bytes.len() as u64;
    if raw_size == 0 || max_item_bytes.is_some_and(|cap| raw_size > cap) {
        return Ok(None);
    }
    let hash = sha256_hex(&png_bytes);
    let (blob_ref, stored_size, format_tag, thumb_ref) = if optimize_images {
        run_isolated_parser("ingest_image_optimize_and_thumb", || {
            blobs.put_optimized_image_with_thumbnail(&png_bytes)
        })??
    } else {
        let href = blobs.put_bytes(&png_bytes)?;
        let thumb = run_isolated_parser("import_image_thumbnail", || {
            blobs.put_image_thumbnail(&png_bytes)
        })
        .ok()
        .and_then(Result::ok);
        (href, raw_size, "PNG", thumb)
    };

    let mut formats = vec![NewFormatRecord::canonical_blob(
        CANONICAL_MIME_IMAGE_PNG,
        blob_ref,
        stored_size,
    )];
    formats.extend(stage_native_formats(blobs, native_formats)?);

    let preview = format!("截图 {width}×{height} · {}", format_bytes(stored_size));
    let mut meta = Map::new();
    meta.insert("width".to_owned(), json!(width));
    meta.insert("height".to_owned(), json!(height));
    meta.insert("format".to_owned(), json!(format_tag));
    meta.insert("original_bytes".to_owned(), json!(raw_size));
    attach_source_window_title_meta(&mut meta, source_window_title, src_app, false);

    let rec = NewClipRecord {
        content_hash: hash,
        kind: ClipKind::Image,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: preview,
        search_text: format!("image {width}x{height}"),
        pinyin_index: String::new(),
        thumb_ref,
        meta_json: Value::Object(meta).to_string(),
        source_app_name,
        source_app_id,
        byte_size: stored_size,
        timestamp_ms,
        formats,
    };
    Ok(Some((rec, None, None)))
}

#[expect(
    clippy::too_many_arguments,
    reason = "stages the text payload builder inputs for one clipboard ingestion"
)]
fn build_text_clip_record(
    blobs: &dyn BlobStorePort,
    plain: String,
    native_formats: Vec<CapturedNativeFormat>,
    source_app_name: Option<String>,
    source_app_id: Option<String>,
    source_window_title: Option<&str>,
    timestamp_ms: i64,
    max_item_bytes: Option<u64>,
    mask_sensitive_title: bool,
) -> Result<Option<BuiltClipParts>, ClipboardXError> {
    let src_app = source_app_name.as_deref();
    if plain.trim().is_empty() {
        return Ok(None);
    }
    let byte_size = plain.len() as u64;
    if max_item_bytes.is_some_and(|cap| byte_size > cap) {
        return Ok(None);
    }

    let hash = sha256_hex(plain.as_bytes());
    let inspected = run_isolated_parser("ingest_text_inspector", || inspect_text(&plain))?;
    let preview = truncate_preview(&plain);
    let indexed_text = truncate_utf8_bytes(&plain, SEARCH_TEXT_INDEX_LIMIT_BYTES);
    let pinyin_idx = build_pinyin_index(indexed_text);
    let canonical_fmt = stage_canonical_bytes(blobs, CANONICAL_MIME_TEXT_PLAIN, plain.as_bytes())?;

    let mut formats = vec![canonical_fmt];
    formats.extend(stage_native_formats(blobs, native_formats)?);

    let mut meta = Map::new();
    meta.insert("chars".to_owned(), json!(plain.chars().count()));
    meta.insert("lines".to_owned(), json!(plain.lines().count().max(1)));
    meta.insert("color_hex".to_owned(), json!(inspected.color_hex));
    attach_semantic_meta(&mut meta, &inspected.insights);
    let mask_title = mask_sensitive_title && inspected.insights.sensitive.is_some();
    attach_source_window_title_meta(&mut meta, source_window_title, src_app, mask_title);

    let rec = NewClipRecord {
        content_hash: hash.clone(),
        kind: ClipKind::Text,
        subtype: inspected.subtype,
        detected_lang: inspected.detected_lang,
        preview_text: preview,
        search_text: indexed_text.to_owned(),
        pinyin_index: pinyin_idx,
        thumb_ref: None,
        meta_json: Value::Object(meta).to_string(),
        source_app_name,
        source_app_id,
        byte_size,
        timestamp_ms,
        formats,
    };
    Ok(Some((rec, Some(hash), Some(plain))))
}

fn build_files_record(
    blobs: &dyn BlobStorePort,
    paths: Vec<String>,
    native_formats: Vec<CapturedNativeFormat>,
    source_app_name: Option<String>,
    source_app_id: Option<String>,
    source_window_title: Option<&str>,
    timestamp_ms: i64,
) -> Result<Option<BuiltClipParts>, ClipboardXError> {
    let src_app = source_app_name.as_deref();
    if paths.is_empty() {
        return Ok(None);
    }
    let joined = paths.join("\n");
    let serialized = serde_json::to_string(&paths)
        .map_err(|err| ClipboardXError::validation(err.to_string()))?;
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
    let mut meta = Map::new();
    meta.insert("file_count".to_owned(), json!(paths.len()));
    meta.insert("paths".to_owned(), json!(paths));
    attach_source_window_title_meta(&mut meta, source_window_title, src_app, false);

    let mut formats = vec![stage_canonical_bytes(
        blobs,
        CANONICAL_MIME_URI_LIST,
        joined.as_bytes(),
    )?];
    formats.extend(stage_native_formats(blobs, native_formats)?);

    let rec = NewClipRecord {
        content_hash: hash,
        kind: ClipKind::Files,
        subtype: SmartSubtype::Plain,
        detected_lang: None,
        preview_text: preview,
        search_text: indexed_text.to_owned(),
        pinyin_index: pinyin_idx,
        thumb_ref: None,
        meta_json: Value::Object(meta).to_string(),
        source_app_name,
        source_app_id,
        byte_size: 0,
        timestamp_ms,
        formats,
    };
    Ok(Some((rec, None, None)))
}
#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn counterexample_large_richtext_record_stages_html_and_rtf_formats_in_cas_blobs() -> TestResult
    {
        let dir = std::env::temp_dir().join(format!(
            "cbx_record_builder_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let blobs = cbx_storage::BlobStore::new(dir.join("blobs"))?;

        let large_html = format!("<p>{}</p>", "rich-segment-".repeat(6_000));
        let large_rtf = format!("{{\\rtf1 {}}}", "rtf-body-".repeat(8_000));
        assert!(large_html.len() > INLINE_TEXT_LIMIT_BYTES);
        assert!(large_rtf.len() > INLINE_TEXT_LIMIT_BYTES);

        let built = build_clip_record(
            &blobs,
            ClipBuildRequest {
                payload: ClipboardPayload::RichText {
                    plain: "Large rich summary".to_owned(),
                    html: Some(large_html.clone()),
                    rtf: Some(large_rtf.clone()),
                },
                native_formats: Vec::new(),
                source_app_name: Some("Ditto".to_owned()),
                source_app_id: None,
                source_window_title: None,
                timestamp_ms: 12_345,
                max_item_bytes: None,
                mask_sensitive_title: false,
                optimize_images: false,
            },
        )?
        .ok_or("expected built large richtext record")?;

        let rec = built.record;
        assert!(
            rec.formats
                .iter()
                .any(|f| f.format_name == CANONICAL_MIME_TEXT_PLAIN)
        );
        let html_fmt = rec
            .formats
            .iter()
            .find(|f| f.format_name == CANONICAL_MIME_TEXT_HTML)
            .ok_or("missing text/html format")?;
        let rtf_fmt = rec
            .formats
            .iter()
            .find(|f| f.format_name == CANONICAL_MIME_TEXT_RTF)
            .ok_or("missing text/rtf format")?;
        assert_eq!(
            blobs.get_bytes(html_fmt.blob_hash.as_deref().ok_or("expected html blob")?)?,
            large_html.as_bytes()
        );
        assert_eq!(
            blobs.get_bytes(rtf_fmt.blob_hash.as_deref().ok_or("expected rtf blob")?)?,
            large_rtf.as_bytes()
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
