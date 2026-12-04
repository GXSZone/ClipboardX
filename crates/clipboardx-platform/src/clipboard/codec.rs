#![forbid(unsafe_code)]

use clipboardx_model::ClipboardPayload;
use sha2::{Digest, Sha256};

/// Hard byte ceiling (`16 MiB`) for text, HTML, and RTF clipboard payloads so huge Office /
/// Excel selections cannot stall the watcher thread or bloat SQLite (Ditto #181).
pub const MAX_CLIP_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Upper bound on single-line plain text length treated as auxiliary `alt`/filename metadata
/// alongside a pure single-`<img>` HTML wrapper copied from a browser.
const MAX_IMAGE_SHELL_ALT_CHARS: usize = 120;

/// Hard decoded pixel count ceiling (`25 MP`, ~100 MiB RGBA peak) to prevent decompression bombs.
pub(super) const MAX_IMAGE_DECODE_PIXELS: u64 = 25_000_000;
/// Hard single-axis pixel ceiling before refusing decode.
pub(super) const MAX_IMAGE_DECODE_DIMENSION: u32 = 12_000;
pub(super) const PNG_MAGIC_HEADER: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug, PartialEq, Eq)]
enum PngPassthroughResult {
    /// Valid PNG/IHDR header within anti-OOM bounds; returned zero-copy without pixel decode.
    Passthrough {
        payload: ClipboardPayload,
        hash: String,
    },
    /// Valid PNG/IHDR header whose declared dimensions exceed the anti-OOM budget;
    /// must be rejected immediately without falling back to `ctx.get_image()`.
    Oversized { width: u32, height: u32 },
    /// Raw bytes do not start with a valid PNG/IHDR header (e.g. DIB/TIFF/BMP);
    /// caller should fall back to `ctx.get_image()` decode and PNG encoding.
    Fallback,
}

pub(super) fn read_png_ihdr_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    if raw.len() < 24 || !raw.starts_with(PNG_MAGIC_HEADER) || &raw[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]);
    let h = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]);
    (w > 0 && h > 0).then_some((w, h))
}

/// Validates decoded dimensions against anti-OOM decompression-bomb bounds.
pub(super) fn dimensions_within_decode_budget(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_IMAGE_DECODE_DIMENSION
        && height <= MAX_IMAGE_DECODE_DIMENSION
        && u64::from(width).saturating_mul(u64::from(height)) <= MAX_IMAGE_DECODE_PIXELS
}

/// Evaluates raw bytes read from the OS native PNG clipboard format.
/// Valid headers within anti-OOM bounds are wrapped zero-copy into `ClipboardPayload::Image`;
/// oversized headers are rejected immediately before any pixel decoder can allocate memory.
fn try_extract_passthrough_png_payload(raw_bytes: Vec<u8>) -> PngPassthroughResult {
    let Some((width, height)) = read_png_ihdr_dimensions(&raw_bytes) else {
        return PngPassthroughResult::Fallback;
    };
    if !dimensions_within_decode_budget(width, height) {
        return PngPassthroughResult::Oversized { width, height };
    }
    let payload = ClipboardPayload::Image {
        png_bytes: raw_bytes,
        width,
        height,
    };
    let hash = payload_hash(&payload);
    PngPassthroughResult::Passthrough { payload, hash }
}

pub(super) fn resolve_clipboard_image_payload<F>(
    native_png_bytes: Option<Vec<u8>>,
    fallback_decode: F,
) -> Option<(ClipboardPayload, String)>
where
    F: FnOnce() -> Option<(ClipboardPayload, String)>,
{
    if let Some(raw_png) = native_png_bytes {
        match try_extract_passthrough_png_payload(raw_png) {
            PngPassthroughResult::Passthrough { payload, hash } => {
                return Some((payload, hash));
            }
            PngPassthroughResult::Oversized { width, height } => {
                tracing::warn!(
                    width,
                    height,
                    "skipping oversized native PNG clipboard payload before decode to prevent OOM"
                );
                return None;
            }
            PngPassthroughResult::Fallback => {}
        }
    }
    fallback_decode()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SingleImageHtmlShell {
    src: Option<String>,
    alt: Option<String>,
    title: Option<String>,
}

fn decode_basic_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input.as_bytes()[i] == b'&'
            && let Some(rel_semi) = input[i..].find(';')
        {
            let entity = &input[i + 1..i + rel_semi];
            let decoded = match entity {
                "amp" | "AMP" => Some('&'),
                "quot" | "QUOT" => Some('"'),
                "apos" | "APOS" | "#39" | "#x27" | "#X27" => Some('\''),
                "lt" | "LT" => Some('<'),
                "gt" | "GT" => Some('>'),
                "nbsp" | "NBSP" | "#160" | "#xa0" | "#xA0" | "#XA0" => Some(' '),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                i += rel_semi + 1;
                continue;
            }
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_ignorable_html_whitespace_entity(entity: &str) -> bool {
    let lower = entity.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "nbsp"
            | "ensp"
            | "emsp"
            | "thinsp"
            | "zwnj"
            | "zwj"
            | "#9"
            | "#10"
            | "#13"
            | "#32"
            | "#160"
            | "#x9"
            | "#x09"
            | "#xa"
            | "#x0a"
            | "#xd"
            | "#x0d"
            | "#x20"
            | "#xa0"
            | "#x00a0"
            | "#8203"
            | "#x200b"
            | "#65279"
            | "#xfeff"
    )
}

fn find_html_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(i),
                _ => {}
            },
        }
        i += 1;
    }
    None
}

fn find_closing_tag_end_ci(html: &str, start: usize, tag_name: &str) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        let rel_lt = html[i..].find('<')?;
        let lt = i + rel_lt;
        if bytes.get(lt + 1) == Some(&b'/') {
            let mut name_start = lt + 2;
            while name_start < bytes.len() && bytes[name_start].is_ascii_whitespace() {
                name_start += 1;
            }
            let mut name_end = name_start;
            while name_end < bytes.len()
                && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'-')
            {
                name_end += 1;
            }
            if html[name_start..name_end].eq_ignore_ascii_case(tag_name)
                && let Some(gt) = find_html_tag_end(html, name_end)
            {
                return Some(gt + 1);
            }
        }
        i = lt + 1;
    }
    None
}

fn parse_img_tag_attributes(attr_slice: &str, shell: &mut SingleImageHtmlShell) {
    let bytes = attr_slice.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let attr_name = &attr_slice[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let raw_val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let val = &attr_slice[val_start..i];
            if i < bytes.len() && bytes[i] == q {
                i += 1;
            }
            val
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &attr_slice[val_start..i]
        };

        if attr_name.eq_ignore_ascii_case("src") {
            shell.src = Some(decode_basic_html_entities(raw_val));
        } else if attr_name.eq_ignore_ascii_case("alt") {
            shell.alt = Some(decode_basic_html_entities(raw_val));
        } else if attr_name.eq_ignore_ascii_case("title") {
            shell.title = Some(decode_basic_html_entities(raw_val));
        }
    }
}

/// Detects browser "Copy Image" HTML fragments that wrap a single `<img>` element inside
/// boilerplate comments/tags (`<!--StartFragment-->`, `<html>`, `<body>`, `<meta>`, `<style>`,
/// `<a>`, `<figure>`, `<picture>`) with zero visible text outside tags and no table markup.
fn extract_single_image_html_shell(html: &str) -> Option<SingleImageHtmlShell> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut img_count = 0usize;
    let mut shell = SingleImageHtmlShell::default();

    while i < len {
        if bytes[i] == b'<' {
            // HTML comments: `<!--StartFragment-->`, `<!--EndFragment-->`, etc.
            if html[i..].starts_with("<!--") {
                if let Some(rel_end) = html[i + 4..].find("-->") {
                    i = i + 4 + rel_end + 3;
                    continue;
                }
                break;
            }

            let next = bytes.get(i + 1).copied();
            let starts_tag = matches!(
                next,
                Some(b'/' | b'!' | b'?') | Some(b'a'..=b'z') | Some(b'A'..=b'Z')
            );
            if starts_tag {
                let Some(tag_end) = find_html_tag_end(html, i + 1) else {
                    break;
                };
                if !matches!(next, Some(b'!' | b'?')) {
                    let is_closing = next == Some(b'/');
                    let mut name_start = if is_closing { i + 2 } else { i + 1 };
                    while name_start < tag_end && bytes[name_start].is_ascii_whitespace() {
                        name_start += 1;
                    }
                    let mut name_end = name_start;
                    while name_end < tag_end
                        && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'-')
                    {
                        name_end += 1;
                    }
                    let tag_name = &html[name_start..name_end];
                    let is_self_closing = html[name_end..tag_end].trim_end().ends_with('/');

                    if !is_closing {
                        if tag_name.eq_ignore_ascii_case("table")
                            || tag_name.eq_ignore_ascii_case("tr")
                            || tag_name.eq_ignore_ascii_case("td")
                            || tag_name.eq_ignore_ascii_case("th")
                        {
                            return None;
                        }
                        if tag_name.eq_ignore_ascii_case("img") {
                            img_count += 1;
                            if img_count > 1 {
                                return None;
                            }
                            parse_img_tag_attributes(&html[name_end..tag_end], &mut shell);
                        } else if !is_self_closing
                            && (tag_name.eq_ignore_ascii_case("style")
                                || tag_name.eq_ignore_ascii_case("script")
                                || tag_name.eq_ignore_ascii_case("title"))
                        {
                            if let Some(after_close) =
                                find_closing_tag_end_ci(html, tag_end + 1, tag_name)
                            {
                                i = after_close;
                                continue;
                            }
                            break;
                        }
                    }
                }
                i = tag_end + 1;
                continue;
            }
        }

        // Skip whitespace-only HTML entities such as `&nbsp;` outside tags.
        if bytes[i] == b'&'
            && let Some(rel_semi) = html[i..].find(';')
            && rel_semi <= 10
            && is_ignorable_html_whitespace_entity(&html[i + 1..i + rel_semi])
        {
            i += rel_semi + 1;
            continue;
        }

        let Some(ch) = html[i..].chars().next() else {
            break;
        };
        if !ch.is_whitespace() && ch != '\u{200B}' && ch != '\u{FEFF}' {
            // Visible text exists outside tags -> real rich-text selection, not an image shell.
            return None;
        }
        i += ch.len_utf8();
    }

    (img_count == 1).then_some(shell)
}

fn is_single_image_url_like(s: &str) -> bool {
    if s.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:image/")
        || lower.starts_with("blob:")
        || lower.starts_with("file://")
}

fn is_image_shell_auxiliary_plain(plain: &str, shell: &SingleImageHtmlShell) -> bool {
    let trimmed = plain.trim();
    if trimmed.is_empty() || is_single_image_url_like(trimmed) {
        return true;
    }
    if let Some(src) = shell.src.as_deref()
        && !src.trim().is_empty()
        && trimmed == src.trim()
    {
        return true;
    }
    if let Some(alt) = shell.alt.as_deref()
        && !alt.trim().is_empty()
        && trimmed == alt.trim()
    {
        return true;
    }
    if let Some(title) = shell.title.as_deref()
        && !title.trim().is_empty()
        && trimmed == title.trim()
    {
        return true;
    }
    !trimmed.contains('\n')
        && !trimmed.contains('\r')
        && !trimmed.contains('\t')
        && trimmed.chars().count() <= MAX_IMAGE_SHELL_ALT_CHARS
}

/// Decides whether simultaneous `Text + (HTML | RTF)` clipboard representations (such as
/// spreadsheet cells copied from Excel/WPS or formatted Word/browser selections that also
/// place a fallback preview bitmap on the clipboard) should take precedence over `Image`.
///
/// Browser "Copy Image" actions often populate `Image` alongside a single-`<img>` HTML shell
/// (without `RTF`) and an image URL or short `alt` string as plain text; when `has_image` is
/// `true`, those shells yield to `ClipboardPayload::Image`.
fn prefer_rich_text_over_image(
    plain: Option<&str>,
    html: Option<&str>,
    rtf: Option<&str>,
    has_image: bool,
) -> bool {
    let Some(plain_text) = plain.filter(|p| !p.trim().is_empty()) else {
        return false;
    };
    if rtf.is_some() {
        return true;
    }
    let Some(html_text) = html else {
        return false;
    };
    if has_image
        && let Some(shell) = extract_single_image_html_shell(html_text)
        && is_image_shell_auxiliary_plain(plain_text, &shell)
    {
        return false;
    }
    true
}

/// Strips Windows `CF_HTML` metadata headers (`Version:0.9`, `StartHTML:`, `EndHTML:`, etc.)
/// before writing HTML back to the OS clipboard so `clipboard-rs` never double-wraps headers on
/// round-trip paste (`clipboard-rs #28/#32`).
///
/// Extracts the inner `<!--StartFragment-->...<!--EndFragment-->` fragment when present (or the
/// HTML body following the header block), unwrapping accidental nested `CF_HTML` wrappers while
/// leaving ordinary HTML untouched.
pub fn normalize_html_for_clipboard_write(html: &str) -> String {
    let mut current = html;
    for _ in 0..4 {
        match strip_single_cf_html_layer(current) {
            Some(inner) => current = inner,
            None => break,
        }
    }
    current.to_owned()
}

fn is_cf_html_header_line(line: &str) -> bool {
    let Some((key, _)) = line.split_once(':') else {
        return false;
    };
    let key = key.trim();
    key.eq_ignore_ascii_case("Version")
        || key.eq_ignore_ascii_case("StartHTML")
        || key.eq_ignore_ascii_case("EndHTML")
        || key.eq_ignore_ascii_case("StartFragment")
        || key.eq_ignore_ascii_case("EndFragment")
        || key.eq_ignore_ascii_case("StartSelection")
        || key.eq_ignore_ascii_case("EndSelection")
        || key.eq_ignore_ascii_case("SourceURL")
}

fn strip_single_cf_html_layer(input: &str) -> Option<&str> {
    let trimmed = input
        .strip_prefix('\u{FEFF}')
        .unwrap_or(input)
        .trim_start_matches([' ', '\t', '\r', '\n']);
    if trimmed.is_empty() || trimmed.starts_with('<') {
        return None;
    }

    let mut offset = 0usize;
    let mut saw_version_or_start_first = false;
    let mut saw_start_html = false;
    let mut header_lines = 0usize;

    while offset < trimmed.len() {
        let rest = &trimmed[offset..];
        let (line, line_len) = match rest.find('\n') {
            Some(pos) => (&rest[..pos], pos + 1),
            None => (rest, rest.len()),
        };
        let clean_line = line.trim_end_matches('\r').trim();
        if clean_line.is_empty() {
            if header_lines > 0 {
                offset += line_len;
                break;
            }
            offset += line_len;
            continue;
        }
        if !is_cf_html_header_line(clean_line) {
            break;
        }
        if let Some((key, _)) = clean_line.split_once(':') {
            let key = key.trim();
            if header_lines == 0
                && (key.eq_ignore_ascii_case("Version") || key.eq_ignore_ascii_case("StartHTML"))
            {
                saw_version_or_start_first = true;
            }
            if key.eq_ignore_ascii_case("StartHTML") {
                saw_start_html = true;
            }
        }
        header_lines += 1;
        offset += line_len;
    }

    if !saw_version_or_start_first || !saw_start_html {
        return None;
    }

    let body = trimmed[offset..].trim_start_matches(['\r', '\n']);
    if let Some(fragment) = extract_cf_html_fragment(body) {
        Some(fragment)
    } else {
        Some(body)
    }
}

fn extract_cf_html_fragment(body: &str) -> Option<&str> {
    const START_MARKER: &str = "<!--StartFragment-->";
    const END_MARKER: &str = "<!--EndFragment-->";
    let start_pos = body.find(START_MARKER)?;
    let content_start = start_pos + START_MARKER.len();
    let rel_end = body[content_start..].rfind(END_MARKER)?;
    let fragment = &body[content_start..content_start + rel_end];
    Some(fragment)
}

fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

fn apply_text_budget(
    plain: Option<String>,
    html: Option<String>,
    rtf: Option<String>,
    max_bytes: usize,
) -> (Option<String>, Option<String>, Option<String>) {
    let bounded_html = html.and_then(|h| {
        if h.len() > max_bytes {
            tracing::warn!(
                bytes = h.len(),
                limit = max_bytes,
                "dropping oversized clipboard HTML payload to protect memory and database"
            );
            None
        } else {
            Some(h)
        }
    });
    let bounded_rtf = rtf.and_then(|r| {
        if r.len() > max_bytes {
            tracing::warn!(
                bytes = r.len(),
                limit = max_bytes,
                "dropping oversized clipboard RTF payload to protect memory and database"
            );
            None
        } else {
            Some(r)
        }
    });
    let bounded_plain = plain.map(|p| {
        if p.len() > max_bytes {
            tracing::warn!(
                bytes = p.len(),
                limit = max_bytes,
                "truncating oversized clipboard plain text payload at UTF-8 boundary"
            );
            truncate_utf8_bytes(&p, max_bytes)
        } else {
            p
        }
    });
    (bounded_plain, bounded_html, bounded_rtf)
}

/// Returns `true` when `html` contains visible non-whitespace text outside markup tags, comments,
/// `<head>`/`<style>`/`<script>`/`<title>` blocks, and ignorable whitespace entities (`&nbsp;`).
fn has_substantive_html(html: &str) -> bool {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] == b'<' {
            if html[i..].starts_with("<!--") {
                if let Some(rel_end) = html[i + 4..].find("-->") {
                    i = i + 4 + rel_end + 3;
                    continue;
                }
                break;
            }
            let next = bytes.get(i + 1).copied();
            let starts_tag = matches!(
                next,
                Some(b'/' | b'!' | b'?') | Some(b'a'..=b'z') | Some(b'A'..=b'Z')
            );
            if starts_tag {
                let Some(tag_end) = find_html_tag_end(html, i + 1) else {
                    break;
                };
                if !matches!(next, Some(b'!' | b'?' | b'/')) {
                    let mut name_start = i + 1;
                    while name_start < tag_end && bytes[name_start].is_ascii_whitespace() {
                        name_start += 1;
                    }
                    let mut name_end = name_start;
                    while name_end < tag_end
                        && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'-')
                    {
                        name_end += 1;
                    }
                    let tag_name = &html[name_start..name_end];
                    let is_self_closing = html[name_end..tag_end].trim_end().ends_with('/');
                    if !is_self_closing
                        && (tag_name.eq_ignore_ascii_case("style")
                            || tag_name.eq_ignore_ascii_case("script")
                            || tag_name.eq_ignore_ascii_case("title")
                            || tag_name.eq_ignore_ascii_case("head"))
                    {
                        if let Some(after_close) =
                            find_closing_tag_end_ci(html, tag_end + 1, tag_name)
                        {
                            i = after_close;
                            continue;
                        }
                        break;
                    }
                }
                i = tag_end + 1;
                continue;
            }
        }

        if bytes[i] == b'&'
            && let Some(rel_semi) = html[i..].find(';')
            && rel_semi <= 10
            && is_ignorable_html_whitespace_entity(&html[i + 1..i + rel_semi])
        {
            i += rel_semi + 1;
            continue;
        }

        let Some(ch) = html[i..].chars().next() else {
            break;
        };
        if !ch.is_whitespace() && ch != '\u{200B}' && ch != '\u{FEFF}' {
            return true;
        }
        i += ch.len_utf8();
    }

    false
}

fn is_rtf_metadata_destination(word: &str) -> bool {
    matches!(
        word,
        "fonttbl"
            | "colortbl"
            | "stylesheet"
            | "info"
            | "pict"
            | "object"
            | "header"
            | "footer"
            | "headerl"
            | "headerr"
            | "headerf"
            | "footerl"
            | "footerr"
            | "footerf"
            | "listtable"
            | "listoverridetable"
            | "rsidtbl"
            | "generator"
            | "themedata"
            | "colorschememapping"
            | "datastore"
            | "latentstyles"
            | "mmathPr"
            | "xmlnstbl"
    )
}

pub(super) const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Returns `true` when `rtf` contains visible non-whitespace text after stripping RTF control
/// words, braces, and metadata destination groups (`\fonttbl`, `\colortbl`, `\*`, etc.).
fn has_substantive_rtf(rtf: &str) -> bool {
    let bytes = rtf.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut skip_group_depth: Option<usize> = None;
    let mut just_opened_group = false;

    while i < len {
        let b = bytes[i];
        match b {
            b'{' => {
                depth = depth.saturating_add(1);
                just_opened_group = true;
                i += 1;
            }
            b'}' => {
                if skip_group_depth == Some(depth) {
                    skip_group_depth = None;
                }
                depth = depth.saturating_sub(1);
                just_opened_group = false;
                i += 1;
            }
            b'\\' => {
                let in_skip = skip_group_depth.is_some();
                i += 1;
                if i >= len {
                    break;
                }
                let next = bytes[i];
                if next == b'*' {
                    if just_opened_group && skip_group_depth.is_none() {
                        skip_group_depth = Some(depth);
                    }
                    just_opened_group = false;
                    i += 1;
                } else if matches!(next, b'\\' | b'{' | b'}' | b'_') {
                    just_opened_group = false;
                    if !in_skip {
                        return true;
                    }
                    i += 1;
                } else if next == b'\'' {
                    just_opened_group = false;
                    if i + 2 < len
                        && let (Some(hi), Some(lo)) =
                            (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
                    {
                        let decoded = (hi << 4) | lo;
                        if !in_skip && decoded > 0x20 && decoded != 0xA0 {
                            return true;
                        }
                        i += 3;
                    } else {
                        i += 1;
                    }
                } else if next.is_ascii_alphabetic() {
                    let word_start = i;
                    while i < len && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word = &rtf[word_start..i];
                    let num_start = i;
                    if i < len && bytes[i] == b'-' {
                        i += 1;
                    }
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let num_slice = &rtf[num_start..i];
                    // Optional single space delimiter terminating an RTF control word.
                    if i < len && bytes[i] == b' ' {
                        i += 1;
                    }
                    if just_opened_group
                        && skip_group_depth.is_none()
                        && is_rtf_metadata_destination(word)
                    {
                        skip_group_depth = Some(depth);
                    } else if !in_skip
                        && word == "u"
                        && let Ok(raw_code) = num_slice.parse::<i32>()
                    {
                        let code_unit = if raw_code < 0 {
                            raw_code.wrapping_add(65_536) as u32
                        } else {
                            raw_code as u32
                        };
                        if let Some(ch) = char::from_u32(code_unit)
                            && !ch.is_whitespace()
                            && ch != '\u{00A0}'
                            && ch != '\u{200B}'
                            && ch != '\u{FEFF}'
                        {
                            return true;
                        }
                    }
                    just_opened_group = false;
                } else {
                    // Single-symbol control character such as `\~`, `\-`, `\r`, `\n`.
                    just_opened_group = false;
                    i += 1;
                }
            }
            _ => {
                let Some(ch) = rtf[i..].chars().next() else {
                    break;
                };
                if !ch.is_whitespace() {
                    just_opened_group = false;
                    if skip_group_depth.is_none() && ch != '\u{200B}' && ch != '\u{FEFF}' {
                        return true;
                    }
                }
                i += ch.len_utf8();
            }
        }
    }

    false
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ClipboardReadOutcome {
    Captured(ClipboardPayload, String),
    Skipped,
    Empty,
}

pub(super) fn resolve_clipboard_text_or_image_payload<F>(
    plain: Option<String>,
    html: Option<String>,
    rtf: Option<String>,
    has_image: bool,
    deferred_word_link_object: bool,
    max_text_bytes: usize,
    read_image: F,
) -> ClipboardReadOutcome
where
    F: FnOnce() -> Option<(ClipboardPayload, String)>,
{
    let had_any_input = plain.is_some() || html.is_some() || rtf.is_some() || has_image;
    let (plain, html, rtf) = apply_text_budget(plain, html, rtf, max_text_bytes);
    let allow_image_read = has_image && !deferred_word_link_object;

    // 2. Structured RichText (non-empty text + HTML/RTF, e.g. Excel/WPS cells or rich documents)
    // takes precedence over auxiliary preview bitmaps placed alongside it.
    if prefer_rich_text_over_image(
        plain.as_deref(),
        html.as_deref(),
        rtf.as_deref(),
        allow_image_read,
    ) {
        let payload = ClipboardPayload::RichText {
            plain: plain.unwrap_or_default(),
            html,
            rtf,
        };
        let hash = payload_hash(&payload);
        return ClipboardReadOutcome::Captured(payload, hash);
    }

    // 3. Pure Image data (screenshots, copied images, canvas exports).
    // Skipped when macOS Microsoft Word advertises deferred link-object promises (Maccy #613/#770).
    if allow_image_read && let Some((payload, hash)) = read_image() {
        return ClipboardReadOutcome::Captured(payload, hash);
    }

    // 4. Plain Text or HTML/RTF without plain text, filtering whitespace-only ghost entries (CopyQ #1728).
    match (plain, html, rtf) {
        (Some(p), None, None) => {
            if p.trim().is_empty() {
                ClipboardReadOutcome::Skipped
            } else {
                let payload = ClipboardPayload::Text { plain: p };
                let hash = payload_hash(&payload);
                ClipboardReadOutcome::Captured(payload, hash)
            }
        }
        (p_opt, h_opt, r_opt) if h_opt.is_some() || r_opt.is_some() => {
            let has_plain_content = p_opt.as_deref().is_some_and(|p| !p.trim().is_empty());
            let has_html_content = h_opt.as_deref().is_some_and(has_substantive_html);
            let has_rtf_content = r_opt.as_deref().is_some_and(has_substantive_rtf);
            if !has_plain_content && !has_html_content && !has_rtf_content {
                return ClipboardReadOutcome::Skipped;
            }
            let payload = ClipboardPayload::RichText {
                plain: p_opt.unwrap_or_default(),
                html: h_opt,
                rtf: r_opt,
            };
            let hash = payload_hash(&payload);
            ClipboardReadOutcome::Captured(payload, hash)
        }
        _ => {
            if had_any_input {
                ClipboardReadOutcome::Skipped
            } else {
                ClipboardReadOutcome::Empty
            }
        }
    }
}

/// Secondary re-encode-resilient fingerprint used only on platforms without OS clipboard
/// sequence counters (Linux) so self-written images/rich text never require a blanket wildcard.
pub(super) fn secondary_payload_fingerprint(payload: &ClipboardPayload) -> Option<String> {
    match payload {
        ClipboardPayload::RichText { plain, .. } if !plain.is_empty() => {
            let mut hasher = Sha256::new();
            hasher.update(b"rich_plain:");
            hasher.update(plain.as_bytes());
            Some(format!("rich_plain:{}", hex::encode(hasher.finalize())))
        }
        ClipboardPayload::Image { width, height, .. } if *width > 0 && *height > 0 => {
            Some(format!("img_dims:{width}x{height}"))
        }
        _ => None,
    }
}

pub(super) fn payload_hash(payload: &ClipboardPayload) -> String {
    let mut hasher = Sha256::new();
    match payload {
        ClipboardPayload::Text { plain } => {
            hasher.update(b"text:");
            hasher.update(plain.as_bytes());
        }
        ClipboardPayload::RichText { plain, html, rtf } => {
            hasher.update(b"rich:");
            hasher.update(plain.as_bytes());
            if let Some(h) = html {
                hasher.update(h.as_bytes());
            }
            if let Some(r) = rtf {
                hasher.update(r.as_bytes());
            }
        }
        ClipboardPayload::Image { png_bytes, .. } => {
            hasher.update(b"img:");
            hasher.update(png_bytes);
        }
        ClipboardPayload::Files { paths } => {
            hasher.update(b"files:");
            for p in paths {
                hasher.update(p.as_bytes());
                hasher.update(b"\n");
            }
        }
    }
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_rich_text_for_spreadsheet_cells_while_preserving_pure_screenshots() {
        assert!(prefer_rich_text_over_image(
            Some("A1\tB1\n10\t20"),
            Some("<table><tr><td>A1</td><td>B1</td></tr></table>"),
            None,
            true,
        ));
        assert!(!prefer_rich_text_over_image(None, None, None, true));
        assert!(!prefer_rich_text_over_image(
            Some(""),
            Some("<img src='x'>"),
            None,
            true,
        ));
    }

    fn make_synthetic_png_with_ihdr(width: u32, height: u32, extra_payload: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(33 + extra_payload.len());
        raw.extend_from_slice(PNG_MAGIC_HEADER);
        raw.extend_from_slice(&13u32.to_be_bytes());
        raw.extend_from_slice(b"IHDR");
        raw.extend_from_slice(&width.to_be_bytes());
        raw.extend_from_slice(&height.to_be_bytes());
        raw.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        raw.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]); // synthetic CRC
        raw.extend_from_slice(extra_payload);
        raw
    }

    #[test]
    fn native_png_passthrough_returns_exact_bytes_without_decode_or_reencode() {
        // Distinctive sentinel trailing bytes prove zero re-encoding occurred.
        let original = make_synthetic_png_with_ihdr(1920, 1080, b"exact-original-chunk-sentinel");
        let expected_bytes = original.clone();

        let mut fallback_called = false;
        let resolved = resolve_clipboard_image_payload(Some(original), || {
            fallback_called = true;
            None
        });

        assert!(
            !fallback_called,
            "valid native PNG must bypass fallback image decoding"
        );
        let expected_payload = ClipboardPayload::Image {
            png_bytes: expected_bytes,
            width: 1920,
            height: 1080,
        };
        let expected_hash = payload_hash(&expected_payload);
        assert_eq!(resolved, Some((expected_payload, expected_hash)));
    }

    #[test]
    fn native_png_passthrough_rejects_over_25mp_bomb_before_fallback_decode() {
        // 6000 x 5000 = 30 MP (> 25 MP budget) with tiny raw byte footprint.
        let bomb_mp = make_synthetic_png_with_ihdr(6_000, 5_000, b"tiny-compressed-bomb");
        assert_eq!(
            try_extract_passthrough_png_payload(bomb_mp.clone()),
            PngPassthroughResult::Oversized {
                width: 6_000,
                height: 5_000,
            }
        );

        let mut fallback_called = false;
        let resolved = resolve_clipboard_image_payload(Some(bomb_mp), || {
            fallback_called = true;
            Some((
                ClipboardPayload::Image {
                    png_bytes: vec![1, 2, 3],
                    width: 1,
                    height: 1,
                },
                "unexpected-fallback".to_owned(),
            ))
        });
        assert!(resolved.is_none());
        assert!(
            !fallback_called,
            "oversized PNG bomb must be rejected immediately and never enter fallback decode"
        );

        // Single-axis ceiling (> 12,000 px) must also be blocked without fallback.
        let bomb_axis = make_synthetic_png_with_ihdr(15_000, 100, b"wide-bomb");
        assert_eq!(
            try_extract_passthrough_png_payload(bomb_axis),
            PngPassthroughResult::Oversized {
                width: 15_000,
                height: 100,
            }
        );
    }

    #[test]
    fn native_png_passthrough_falls_back_on_non_png_or_invalid_header() {
        let bmp_bytes = b"BM\x36\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00".to_vec();
        let tiff_bytes = b"II*\x00\x08\x00\x00\x00not-a-png-header-at-all".to_vec();
        let zero_dim_png = make_synthetic_png_with_ihdr(0, 100, b"");
        let truncated_png = PNG_MAGIC_HEADER.to_vec();

        assert_eq!(
            try_extract_passthrough_png_payload(bmp_bytes.clone()),
            PngPassthroughResult::Fallback
        );
        assert_eq!(
            try_extract_passthrough_png_payload(tiff_bytes),
            PngPassthroughResult::Fallback
        );
        assert_eq!(
            try_extract_passthrough_png_payload(zero_dim_png),
            PngPassthroughResult::Fallback
        );
        assert_eq!(
            try_extract_passthrough_png_payload(truncated_png),
            PngPassthroughResult::Fallback
        );

        let mut fallback_called = false;
        let fallback_payload = ClipboardPayload::Image {
            png_bytes: vec![0x89, b'P', b'N', b'G'],
            width: 32,
            height: 24,
        };
        let expected_hash = payload_hash(&fallback_payload);
        let resolved = resolve_clipboard_image_payload(Some(bmp_bytes), || {
            fallback_called = true;
            Some((fallback_payload.clone(), expected_hash.clone()))
        });
        assert!(fallback_called);
        assert_eq!(resolved, Some((fallback_payload, expected_hash)));
    }

    #[test]
    fn browser_copy_image_single_img_html_shells_yield_to_image_payload() {
        // Chrome / Edge Windows CF_HTML fragment with URL as plain text.
        let chrome_html = concat!(
            "<html>\r\n<body>\r\n",
            "<!--StartFragment-->",
            "<img src=\"https://cdn.example.com/assets/hero.png?w=1200\" alt=\"Hero Banner\"/>",
            "<!--EndFragment-->\r\n</body>\r\n</html>"
        );
        assert!(!prefer_rich_text_over_image(
            Some("https://cdn.example.com/assets/hero.png?w=1200"),
            Some(chrome_html),
            None,
            true,
        ));
        // Same Chrome shell with alt text as plain text.
        assert!(!prefer_rich_text_over_image(
            Some("Hero Banner"),
            Some(chrome_html),
            None,
            true,
        ));

        // Firefox copy image with `<meta>` header, non-ASCII alt, and optional `&nbsp;`.
        let firefox_html = concat!(
            "<meta http-equiv=\"content-type\" content=\"text/html; charset=utf-8\">",
            "<img id=\"preview\" src=\"https://example.org/cat.jpg\" alt=\"小猫 &amp; 夕阳\">",
            "&nbsp;"
        );
        assert!(!prefer_rich_text_over_image(
            Some("小猫 & 夕阳"),
            Some(firefox_html),
            None,
            true,
        ));

        // Edge / Chromium copy linked image wrapped in `<a>` and `<style>`.
        let wrapped_html = concat!(
            "<html><head><style>img { max-width: 100%; }</style></head>",
            "<body><!--StartFragment--><a href=\"https://example.com\">",
            "<img src=\"data:image/png;base64,iVBORw0KGgo=\" title=\"Preview\">",
            "</a><!--EndFragment--></body></html>"
        );
        assert!(!prefer_rich_text_over_image(
            Some("data:image/png;base64,iVBORw0KGgo="),
            Some(wrapped_html),
            None,
            true,
        ));
        assert!(!prefer_rich_text_over_image(
            Some("Preview"),
            Some(wrapped_html),
            None,
            true,
        ));

        // When no image is present on the clipboard, keep RichText instead of yielding.
        assert!(prefer_rich_text_over_image(
            Some("https://cdn.example.com/assets/hero.png?w=1200"),
            Some(chrome_html),
            None,
            false,
        ));
    }

    #[test]
    fn mixed_rich_text_selections_spreadsheets_and_rtf_stay_rich_text() {
        // Mixed web selection containing substantive prose + inline image.
        let article_html = concat!(
            "<html><body><!--StartFragment-->",
            "<p>Architecture overview:</p>",
            "<img src=\"https://example.com/diagram.png\" alt=\"diagram\"/>",
            "<!--EndFragment--></body></html>"
        );
        assert!(prefer_rich_text_over_image(
            Some("Architecture overview:"),
            Some(article_html),
            None,
            true,
        ));

        // Chinese figcaption alongside image has visible text outside tags.
        let figure_html = "<figure><img src=\"https://example.com/a.png\"><figcaption>图 1：系统架构</figcaption></figure>";
        assert!(prefer_rich_text_over_image(
            Some("图 1：系统架构"),
            Some(figure_html),
            None,
            true,
        ));

        // Excel / WPS spreadsheet HTML (even if a cell embeds a tiny icon `<img>`).
        let excel_html = concat!(
            "<html><body><!--StartFragment-->",
            "<table><tr><td>Revenue</td><td>12800</td></tr></table>",
            "<!--EndFragment--></body></html>"
        );
        assert!(prefer_rich_text_over_image(
            Some("Revenue\t12800"),
            Some(excel_html),
            None,
            true,
        ));
        let excel_with_icon_html =
            "<table><tr><td><img src=\"https://example.com/icon.png\"></td></tr></table>";
        assert!(prefer_rich_text_over_image(
            Some("icon"),
            Some(excel_with_icon_html),
            None,
            true,
        ));

        // RTF present alongside image always stays RichText (Word / WPS / Pages).
        assert!(prefer_rich_text_over_image(
            Some("Styled title"),
            Some("<img src=\"https://example.com/a.png\">"),
            Some(r"{\rtf1\ansi Styled title}"),
            true,
        ));

        // Multi-line substantive plain text must not be swallowed even if HTML is a lone `<img>`.
        assert!(prefer_rich_text_over_image(
            Some("First paragraph line\nSecond paragraph line"),
            Some("<img src=\"https://example.com/a.png\">"),
            None,
            true,
        ));
    }

    #[test]
    fn secondary_fingerprints_cover_reencoded_rich_text_and_images() {
        let img = ClipboardPayload::Image {
            png_bytes: vec![1, 2, 3],
            width: 1920,
            height: 1080,
        };
        assert_eq!(
            secondary_payload_fingerprint(&img).as_deref(),
            Some("img_dims:1920x1080")
        );

        let rich = ClipboardPayload::RichText {
            plain: "hello".to_owned(),
            html: Some("<b>hello</b>".to_owned()),
            rtf: None,
        };
        assert!(
            secondary_payload_fingerprint(&rich)
                .as_deref()
                .is_some_and(|s| s.starts_with("rich_plain:"))
        );

        let text = ClipboardPayload::Text {
            plain: "plain".to_owned(),
        };
        assert_eq!(secondary_payload_fingerprint(&text), None);
    }

    #[test]
    fn whitespace_only_plain_and_rich_ghost_entries_are_filtered_out() {
        assert_eq!(
            resolve_clipboard_text_or_image_payload(
                Some("   \t\r\n\u{00A0}  ".to_owned()),
                None,
                None,
                false,
                false,
                MAX_CLIP_TEXT_BYTES,
                || None,
            ),
            ClipboardReadOutcome::Skipped
        );

        let ghost_html = "<html><head><style>body { color: red; }</style></head><body><!--StartFragment--><p>&nbsp;  </p><br><!--EndFragment--></body></html>";
        assert!(!has_substantive_html(ghost_html));
        assert_eq!(
            resolve_clipboard_text_or_image_payload(
                Some(" \n\t ".to_owned()),
                Some(ghost_html.to_owned()),
                None,
                false,
                false,
                MAX_CLIP_TEXT_BYTES,
                || None,
            ),
            ClipboardReadOutcome::Skipped
        );

        let ghost_rtf = r"{\rtf1\ansi\deff0 {\fonttbl{\f0 Arial;}} {\colortbl;\red0\green0\blue0;} \par \tab \'20 \'a0 }";
        assert!(!has_substantive_rtf(ghost_rtf));
        assert_eq!(
            resolve_clipboard_text_or_image_payload(
                Some("   ".to_owned()),
                None,
                Some(ghost_rtf.to_owned()),
                false,
                false,
                MAX_CLIP_TEXT_BYTES,
                || None,
            ),
            ClipboardReadOutcome::Skipped
        );

        // Substantive HTML or RTF with empty plain text is preserved.
        assert!(has_substantive_html("<div><b>Hello</b></div>"));
        assert!(has_substantive_rtf(r"{\rtf1\ansi Hello}"));
        assert!(has_substantive_rtf(r"{\rtf1\ansi \u20013?}"));
        assert!(matches!(
            resolve_clipboard_text_or_image_payload(
                Some("  ".to_owned()),
                Some("<div><b>Hello</b></div>".to_owned()),
                None,
                false,
                false,
                MAX_CLIP_TEXT_BYTES,
                || None,
            ),
            ClipboardReadOutcome::Captured(ClipboardPayload::RichText { .. }, _)
        ));
    }

    #[test]
    fn oversized_office_html_rtf_are_dropped_and_plain_text_truncates_on_utf8_boundary() {
        assert_eq!(MAX_CLIP_TEXT_BYTES, 16 * 1024 * 1024);

        // Multi-byte UTF-8 boundary: "你好世界" = 12 bytes (3 bytes each); cap at 7 -> "你好" (6 bytes).
        assert_eq!(truncate_utf8_bytes("你好世界", 7), "你好");
        assert_eq!(truncate_utf8_bytes("你好世界", 6), "你好");
        assert_eq!(truncate_utf8_bytes("你好世界", 12), "你好世界");

        // Oversized HTML + RTF drop down to bounded plain text (`ClipboardPayload::Text`).
        let outcome = resolve_clipboard_text_or_image_payload(
            Some("你好世界😀".to_owned()),
            Some("<table><tr><td>oversized-html-table</td></tr></table>".to_owned()),
            Some(r"{\rtf1\ansi oversized-rtf-document-content}".to_owned()),
            false,
            false,
            10,
            || None,
        );
        let expected_payload = ClipboardPayload::Text {
            plain: "你好世".to_owned(),
        };
        let expected_hash = payload_hash(&expected_payload);
        assert_eq!(
            outcome,
            ClipboardReadOutcome::Captured(expected_payload, expected_hash)
        );

        // Oversized HTML with no plain text at all is skipped cleanly instead of bloating storage.
        let html_only_oversized = resolve_clipboard_text_or_image_payload(
            None,
            Some("<div>oversized-html-only</div>".to_owned()),
            None,
            false,
            false,
            8,
            || None,
        );
        assert_eq!(html_only_oversized, ClipboardReadOutcome::Skipped);
    }

    #[test]
    fn deferred_word_link_object_skips_image_materialization_while_keeping_text() {
        let mut image_reader_called = false;
        let with_text = resolve_clipboard_text_or_image_payload(
            Some("Bookmarked paragraph".to_owned()),
            Some("<img src=\"cid:word-preview\">".to_owned()),
            None,
            true,
            true,
            MAX_CLIP_TEXT_BYTES,
            || {
                image_reader_called = true;
                Some((
                    ClipboardPayload::Image {
                        png_bytes: vec![1, 2, 3],
                        width: 10,
                        height: 10,
                    },
                    "should-not-happen".to_owned(),
                ))
            },
        );
        assert!(
            !image_reader_called,
            "deferred Word link-object clipboard must never invoke image materialization"
        );
        assert!(matches!(
            with_text,
            ClipboardReadOutcome::Captured(ClipboardPayload::RichText { .. }, _)
        ));

        let mut pure_img_reader_called = false;
        let pure_deferred_image = resolve_clipboard_text_or_image_payload(
            None,
            None,
            None,
            true,
            true,
            MAX_CLIP_TEXT_BYTES,
            || {
                pure_img_reader_called = true;
                None
            },
        );
        assert!(!pure_img_reader_called);
        assert_eq!(pure_deferred_image, ClipboardReadOutcome::Skipped);
    }

    #[test]
    fn normalize_html_for_clipboard_write_strips_cf_html_headers_without_double_wrapping() {
        let cf_html = concat!(
            "Version:0.9\r\n",
            "StartHTML:0000000105\r\n",
            "EndHTML:0000000240\r\n",
            "StartFragment:0000000141\r\n",
            "EndFragment:0000000204\r\n",
            "SourceURL:https://example.com\r\n",
            "<html>\r\n<body>\r\n",
            "<!--StartFragment--><b>Hello &amp; <i>World</i></b><!--EndFragment-->\r\n",
            "</body>\r\n</html>"
        );
        assert_eq!(
            normalize_html_for_clipboard_write(cf_html),
            "<b>Hello &amp; <i>World</i></b>"
        );

        // Nested double-wrapped CF_HTML from prior corrupted round-trips is also unwrapped cleanly.
        let double_wrapped = format!(
            "Version:0.9\r\nStartHTML:0000000097\r\nEndHTML:0000000500\r\nStartFragment:0000000133\r\nEndFragment:0000000460\r\n<html><body><!--StartFragment-->{cf_html}<!--EndFragment--></body></html>"
        );
        assert_eq!(
            normalize_html_for_clipboard_write(&double_wrapped),
            "<b>Hello &amp; <i>World</i></b>"
        );

        // CF_HTML without fragment markers still strips metadata headers and returns clean HTML.
        let header_only = "Version:0.9\r\nStartHTML:0000000060\r\nEndHTML:0000000110\r\n<html><body><p>Body</p></body></html>";
        assert_eq!(
            normalize_html_for_clipboard_write(header_only),
            "<html><body><p>Body</p></body></html>"
        );

        // Ordinary HTML (even mentioning Version:0.9 in text) passes through untouched.
        let plain_html = "<p>Version:0.9 StartHTML:0000000105</p>";
        assert_eq!(normalize_html_for_clipboard_write(plain_html), plain_html);
    }
}
