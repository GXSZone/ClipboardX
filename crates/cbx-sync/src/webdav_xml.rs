//! Dependency-free WebDAV `207 Multi-Status` XML parser extracting direct child filenames and
//! change fingerprints (`ETag`, `Last-Modified`, `Content-Length`) across WebDAV dialects.

use std::collections::{BTreeMap, BTreeSet};

use crate::webdav::RemoteFileMeta;

/// Extracts direct child file entries together with `ETag`, `Last-Modified`, and `Content-Length`
/// metadata from any WebDAV `207 Multi-Status` XML response (`<d:response>`, `<D:response>`,
/// `<ns0:response>`, or `<response>`) without requiring a full XML DOM dependency.
pub fn extract_webdav_propfind_entries(xml: &str, current_dir_leaf: &str) -> Vec<RemoteFileMeta> {
    let lower = xml.to_ascii_lowercase();
    let mut by_name: BTreeMap<String, RemoteFileMeta> = BTreeMap::new();
    let mut cursor = 0usize;
    let mut found_response_blocks = false;

    while let Some((block_start, block_end, next_cursor)) =
        find_next_xml_element(&lower, cursor, "response")
    {
        found_response_blocks = true;
        cursor = next_cursor;
        let block_raw = &xml[block_start..block_end];
        let block_lower = &lower[block_start..block_end];

        let Some(raw_href) = find_first_xml_text(block_raw, block_lower, "href") else {
            continue;
        };
        let (is_collection, etag, last_modified, content_length) =
            extract_ok_propstat_metadata(block_raw, block_lower);
        if is_collection {
            continue;
        }
        let Some(name) = extract_child_filename_from_href(raw_href, current_dir_leaf) else {
            continue;
        };

        by_name.insert(
            name.clone(),
            RemoteFileMeta {
                name,
                etag,
                last_modified,
                content_length,
            },
        );
    }

    if found_response_blocks {
        return by_name.into_values().collect();
    }

    extract_webdav_propfind_filenames(xml, current_dir_leaf)
        .into_iter()
        .map(|name| RemoteFileMeta {
            name,
            etag: None,
            last_modified: None,
            content_length: None,
        })
        .collect()
}

/// Extracts direct child filenames from any WebDAV `207 Multi-Status` XML response (`<d:href>`,
/// `<D:href>`, `<ns0:href>`, or `<href>`) without requiring a full XML DOM dependency.
pub fn extract_webdav_propfind_filenames(xml: &str, current_dir_leaf: &str) -> Vec<String> {
    let mut files = BTreeSet::new();
    let lower = xml.to_ascii_lowercase();
    let mut cursor = 0usize;

    while let Some((val_start, val_end, next_cursor)) =
        find_next_xml_element(&lower, cursor, "href")
    {
        cursor = next_cursor;
        if let Some(name) =
            extract_child_filename_from_href(&xml[val_start..val_end], current_dir_leaf)
        {
            files.insert(name);
        }
    }

    files.into_iter().collect()
}

fn find_next_xml_element(
    lower: &str,
    from: usize,
    target_local: &str,
) -> Option<(usize, usize, usize)> {
    let bytes = lower.as_bytes();
    let mut cursor = from;
    while let Some(rel_lt) = lower[cursor..].find('<') {
        let tag_start = cursor + rel_lt;
        let rel_gt = lower[tag_start..].find('>')?;
        let tag_end = tag_start + rel_gt;
        let tag_inner = lower[tag_start + 1..tag_end].trim();
        cursor = tag_end + 1;

        if tag_inner.starts_with('/') || tag_inner.starts_with('?') || tag_inner.starts_with('!') {
            continue;
        }
        let is_self_closing = tag_inner.ends_with('/');
        let tag_name = tag_inner
            .trim_end_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("");
        let local_name = tag_name.rsplit_once(':').map_or(tag_name, |(_, n)| n);
        if local_name != target_local {
            continue;
        }
        if is_self_closing {
            return Some((cursor, cursor, cursor));
        }

        let mut close_search = cursor;
        while let Some(close_rel) = lower[close_search..].find("</") {
            let c_start = close_search + close_rel;
            let c_gt_rel = lower[c_start..].find('>')?;
            let c_end = c_start + c_gt_rel;
            let c_name = lower[c_start + 2..c_end].trim();
            let c_local = c_name.rsplit_once(':').map_or(c_name, |(_, n)| n);
            if c_local == target_local {
                return Some((cursor, c_start, c_end + 1));
            }
            close_search = c_end + 1;
            if close_search >= bytes.len() {
                break;
            }
        }
        return None;
    }
    None
}

fn find_first_xml_text<'a>(raw: &'a str, lower: &str, target_local: &str) -> Option<&'a str> {
    let (start, end, _) = find_next_xml_element(lower, 0, target_local)?;
    let trimmed = raw[start..end].trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn has_xml_local_tag(lower: &str, target_local: &str) -> bool {
    find_next_xml_element(lower, 0, target_local).is_some()
}

fn decode_xml_basic_entities(raw: &str) -> String {
    raw.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn extract_child_filename_from_href(raw_href: &str, current_dir_leaf: &str) -> Option<String> {
    let trimmed = raw_href.trim();
    if trimmed.is_empty() || trimmed.ends_with('/') {
        return None;
    }
    let path_part = if let Some(scheme_pos) = trimmed.find("://") {
        let after_auth = &trimmed[scheme_pos + 3..];
        after_auth
            .find('/')
            .map_or("", |slash| &after_auth[slash..])
    } else {
        trimmed
    };
    let clean_path = path_part
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_matches('/');
    let raw_segments: Vec<&str> = clean_path.split('/').filter(|s| !s.is_empty()).collect();
    let leaf = raw_segments.last().copied().unwrap_or("");
    let parent_ok = match raw_segments.len() {
        0 => false,
        1 => current_dir_leaf.is_empty(),
        _ => raw_segments[raw_segments.len() - 2].eq_ignore_ascii_case(current_dir_leaf),
    };
    if !parent_ok {
        return None;
    }
    let decoded = percent_decode_str(leaf);
    let decoded_trimmed = decoded.trim();
    if !decoded_trimmed.is_empty()
        && !decoded_trimmed.eq_ignore_ascii_case(current_dir_leaf)
        && !decoded_trimmed.contains('/')
        && !decoded_trimmed.contains('\\')
        && decoded_trimmed != "."
        && decoded_trimmed != ".."
    {
        Some(decoded_trimmed.to_owned())
    } else {
        None
    }
}

fn percent_decode_str(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                decode_hex_nibble(bytes[idx + 1]),
                decode_hex_nibble(bytes[idx + 2]),
            )
        {
            out.push((hi << 4) | lo);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parses an RFC 4918 `<status>` line (e.g. `HTTP/1.1 200 OK`) and returns `true` only for 2xx
/// status codes so failed `<propstat>` sections (such as `404 Not Found` listing missing
/// properties) never pollute file metadata.
fn is_http_2xx_propstat_status(status_line: &str) -> bool {
    let mut parts = status_line.split_whitespace();
    let Some(proto) = parts.next() else {
        return false;
    };
    if !proto.to_ascii_uppercase().starts_with("HTTP/") {
        return false;
    }
    let Some(code_str) = parts.next() else {
        return false;
    };
    code_str
        .parse::<u16>()
        .is_ok_and(|code| (200..=299).contains(&code))
}

fn extract_ok_propstat_metadata(
    block_raw: &str,
    block_lower: &str,
) -> (bool, Option<String>, Option<String>, Option<u64>) {
    let mut cursor = 0usize;
    let mut saw_propstat = false;
    let mut is_collection = false;
    let mut etag: Option<String> = None;
    let mut last_modified: Option<String> = None;
    let mut content_length: Option<u64> = None;

    while let Some((ps_start, ps_end, next_cursor)) =
        find_next_xml_element(block_lower, cursor, "propstat")
    {
        saw_propstat = true;
        cursor = next_cursor;
        let ps_raw = &block_raw[ps_start..ps_end];
        let ps_lower = &block_lower[ps_start..ps_end];

        if let Some(status_text) = find_first_xml_text(ps_raw, ps_lower, "status")
            && !is_http_2xx_propstat_status(status_text)
        {
            continue;
        }

        if has_xml_local_tag(ps_lower, "collection") {
            is_collection = true;
        }
        if etag.is_none() {
            etag = find_first_xml_text(ps_raw, ps_lower, "getetag")
                .map(decode_xml_basic_entities)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
        }
        if last_modified.is_none() {
            last_modified = find_first_xml_text(ps_raw, ps_lower, "getlastmodified")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
        }
        if content_length.is_none() {
            content_length = find_first_xml_text(ps_raw, ps_lower, "getcontentlength")
                .and_then(|s| s.trim().parse::<u64>().ok());
        }
    }

    if saw_propstat {
        return (is_collection, etag, last_modified, content_length);
    }

    let fallback_collection = has_xml_local_tag(block_lower, "collection");
    let fallback_etag = find_first_xml_text(block_raw, block_lower, "getetag")
        .map(decode_xml_basic_entities)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let fallback_lm = find_first_xml_text(block_raw, block_lower, "getlastmodified")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let fallback_len = find_first_xml_text(block_raw, block_lower, "getcontentlength")
        .and_then(|s| s.trim().parse::<u64>().ok());
    (
        fallback_collection,
        fallback_etag,
        fallback_lm,
        fallback_len,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counterexample_propfind_ignores_404_propstat_and_adopts_200_propstat_fields() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/dav/nodes/peer-a.cxs</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag/>
        <D:getlastmodified>Thu, 01 Jan 1970 00:00:00 GMT</D:getlastmodified>
        <D:resourcetype><D:collection/></D:resourcetype>
      </D:prop>
      <D:status>HTTP/1.1 404 Not Found</D:status>
    </D:propstat>
    <D:propstat>
      <D:prop>
        <D:getetag>&quot;etag-v2&quot;</D:getetag>
        <D:getlastmodified>Sun, 20 Dec 2026 12:00:00 GMT</D:getlastmodified>
        <D:getcontentlength>4096</D:getcontentlength>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>"#;

        let entries = extract_webdav_propfind_entries(xml, "nodes");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "peer-a.cxs");
        assert_eq!(entries[0].etag.as_deref(), Some("\"etag-v2\""));
        assert_eq!(
            entries[0].last_modified.as_deref(),
            Some("Sun, 20 Dec 2026 12:00:00 GMT")
        );
        assert_eq!(entries[0].content_length, Some(4096));
    }

    #[test]
    fn property_http_2xx_propstat_status_filter_accepts_only_200_to_299() {
        for code in 100u16..600 {
            let line = format!("HTTP/1.1 {code} Reason");
            assert_eq!(
                is_http_2xx_propstat_status(&line),
                (200..=299).contains(&code)
            );
        }
        assert!(!is_http_2xx_propstat_status(""));
        assert!(!is_http_2xx_propstat_status("INVALID 200 OK"));
    }
}
