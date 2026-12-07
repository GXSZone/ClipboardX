#![forbid(unsafe_code)]

use clipboardx_model::ClipboardPayload;
use clipboardx_platform_shared::AtomicClipboardTextSnapshot;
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

fn decode_html_entity(entity: &str) -> Option<char> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code);
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code);
    }
    match entity {
        "amp" | "AMP" => Some('&'),
        "quot" | "QUOT" => Some('"'),
        "apos" | "APOS" => Some('\''),
        "lt" | "LT" => Some('<'),
        "gt" | "GT" => Some('>'),
        "nbsp" | "NBSP" => Some(' '),
        _ => None,
    }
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
            if let Some(ch) = decode_html_entity(entity) {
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

/// Extracts readable plain text from an HTML snippet or Windows `CF_HTML` payload by stripping
/// `CF_HTML` headers, comments, `<head>`/`<style>`/`<script>`/`<title>` blocks, and HTML tags,
/// while preserving block/line breaks and decoding named and numeric HTML entities.
pub(super) fn extract_visible_text_from_html(html: &str) -> Option<String> {
    let normalized = normalize_html_for_clipboard_write(html);
    let src = normalized.as_str();
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len.min(4096));
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'<' {
            if src[i..].starts_with("<!--") {
                if let Some(rel_end) = src[i + 4..].find("-->") {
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
                let Some(tag_end) = find_html_tag_end(src, i + 1) else {
                    break;
                };
                let is_closing = next == Some(b'/');
                if !matches!(next, Some(b'!' | b'?')) {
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
                    let tag_name = &src[name_start..name_end];
                    let is_self_closing = src[name_end..tag_end].trim_end().ends_with('/');
                    if !is_closing
                        && !is_self_closing
                        && (tag_name.eq_ignore_ascii_case("style")
                            || tag_name.eq_ignore_ascii_case("script")
                            || tag_name.eq_ignore_ascii_case("title")
                            || tag_name.eq_ignore_ascii_case("head"))
                    {
                        if let Some(after_close) =
                            find_closing_tag_end_ci(src, tag_end + 1, tag_name)
                        {
                            i = after_close;
                            continue;
                        }
                        break;
                    }
                    let emits_newline = tag_name.eq_ignore_ascii_case("br")
                        || (is_closing
                            && (tag_name.eq_ignore_ascii_case("p")
                                || tag_name.eq_ignore_ascii_case("div")
                                || tag_name.eq_ignore_ascii_case("li")
                                || tag_name.eq_ignore_ascii_case("tr")
                                || tag_name.eq_ignore_ascii_case("h1")
                                || tag_name.eq_ignore_ascii_case("h2")
                                || tag_name.eq_ignore_ascii_case("h3")
                                || tag_name.eq_ignore_ascii_case("h4")
                                || tag_name.eq_ignore_ascii_case("h5")
                                || tag_name.eq_ignore_ascii_case("h6")));
                    if emits_newline && !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                i = tag_end + 1;
                continue;
            }
        }

        if bytes[i] == b'&'
            && let Some(rel_semi) = src[i..].find(';')
            && rel_semi <= 12
        {
            let entity = &src[i + 1..i + rel_semi];
            if let Some(ch) = decode_html_entity(entity) {
                out.push(ch);
                i += rel_semi + 1;
                continue;
            }
        }

        let Some(ch) = src[i..].chars().next() else {
            break;
        };
        if ch != '\r' {
            out.push(ch);
        }
        i += ch.len_utf8();
    }

    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Deterministic classification of cross-format Windows clipboard corruption where raw bytes from
/// `CF_LOCALE` (4-byte LCID) or `CF_HTML` (UTF-8 `Version:0.9\r\nStartHTML:...`) were decoded as
/// UTF-16LE text (GitHub Issue #19).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum WindowsPlainTextCorruption {
    /// UTF-8 `CF_HTML` bytes were decoded as UTF-16LE (producing CJK mojibake such as `敖獲潩...`).
    CfHtmlHeaderMisreadAsUtf16 { recovered_html: String },
    /// Single character matches the clipboard's `CF_LOCALE` LCID (e.g. `0x0804` -> `ࠄ`).
    LocaleLcidMisread { lcid: u32, html_contradicts: bool },
}

fn utf16_le_bytes_of_str(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len().saturating_mul(2));
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// Returns `true` when `raw_bytes` begins with an ASCII Windows `CF_HTML` header signature
/// (`Version:` + `StartHTML:`/`EndHTML:`/`StartFragment:`, or `StartHTML:` + `EndHTML:`).
/// Genuine UTF-16LE plain text containing `"Version:0.9"` has interleaved `0x00` high bytes and
/// therefore can never match this ASCII signature.
fn is_cf_html_ascii_prefix(raw_bytes: &[u8]) -> bool {
    let end = raw_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(raw_bytes.len());
    let prefix = &raw_bytes[..end.min(512)];
    let Ok(ascii_head) = std::str::from_utf8(prefix) else {
        return false;
    };
    let trimmed = ascii_head
        .strip_prefix('\u{FEFF}')
        .unwrap_or(ascii_head)
        .trim_start_matches([' ', '\t', '\r', '\n']);
    let mut saw_version = false;
    let mut saw_start_html = false;
    let mut saw_other_cf_header = false;
    for line in trimmed.lines().take(8) {
        let clean = line.trim_end_matches('\r').trim();
        if clean.is_empty() {
            break;
        }
        if !is_cf_html_header_line(clean) {
            break;
        }
        if let Some((key, _)) = clean.split_once(':') {
            let key = key.trim();
            if key.eq_ignore_ascii_case("Version") {
                saw_version = true;
            } else if key.eq_ignore_ascii_case("StartHTML") {
                saw_start_html = true;
            } else {
                saw_other_cf_header = true;
            }
        }
    }
    (saw_version && (saw_start_html || saw_other_cf_header))
        || (saw_start_html && saw_other_cf_header)
}

pub(super) fn detect_corrupted_windows_plain_text(
    plain: &str,
    raw_utf16_le: Option<&[u8]>,
    html: Option<&str>,
    locale_lcid: Option<u32>,
) -> Option<WindowsPlainTextCorruption> {
    if plain.is_empty() {
        return None;
    }

    // Signature A: raw UTF-16LE bytes actually begin with an ASCII `CF_HTML` header.
    let owned_bytes;
    let candidate_bytes = match raw_utf16_le {
        Some(bytes) if !bytes.is_empty() => bytes,
        _ => {
            owned_bytes = utf16_le_bytes_of_str(plain);
            &owned_bytes
        }
    };
    if is_cf_html_ascii_prefix(candidate_bytes) {
        let end = candidate_bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(candidate_bytes.len());
        let recovered_html = String::from_utf8_lossy(&candidate_bytes[..end]).into_owned();
        return Some(WindowsPlainTextCorruption::CfHtmlHeaderMisreadAsUtf16 { recovered_html });
    }

    // Signature B: single non-ASCII, non-CJK character whose Unicode scalar equals `CF_LOCALE`
    // low 16 bits (e.g. `zh-CN` LCID `0x0804` -> U+0804 `ࠄ`).
    let mut chars = plain.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        let cp = ch as u32;
        let is_cjk = (0x4E00..=0x9FFF).contains(&cp);
        if cp >= 0x0400
            && !is_cjk
            && let Some(lcid) = locale_lcid
            && (lcid & 0xFFFF) == cp
        {
            let html_contradicts = html.is_some_and(|h| {
                extract_visible_text_from_html(h).is_some_and(|text| text != plain)
                    || (cp == 0x0804 && !h.trim().is_empty())
            });
            // Samaritan letter U+0804 (`ࠄ`) matching zh-CN `CF_LOCALE` (`0x0804`) is a known
            // cross-format clipboard corruption signature and is never written dirty even if
            // no HTML fallback is available.
            let unrecoverable_locale_artifact = html_contradicts || cp == 0x0804;
            return Some(WindowsPlainTextCorruption::LocaleLcidMisread {
                lcid,
                html_contradicts: unrecoverable_locale_artifact,
            });
        }
    }

    None
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum AtomicTextResolution {
    Ready {
        plain: Option<String>,
        html: Option<String>,
        rtf: Option<String>,
    },
    SkipCorrupted,
}

/// Validates and self-heals a Windows atomic clipboard text snapshot.
///
/// When `CF_UNICODETEXT` matches a deterministic `CF_LOCALE` or `CF_HTML` misread signature:
/// 1. Retries up to two short backoffs (`30ms`, `60ms`) to capture clean `CF_UNICODETEXT` once
///    the source app finishes committing formats.
/// 2. If still corrupted, losslessly recovers readable plain text from the accompanying `HTML`
///    fragment (or re-decoded UTF-8 `CF_HTML` bytes), refusing to ingest mojibake when recovery
///    is impossible.
/// 3. Preserves genuine user copies of rare single characters when no contradicting HTML exists.
pub(super) fn resolve_atomic_text_snapshot<R, S>(
    initial: AtomicClipboardTextSnapshot,
    mut reread: R,
    mut sleep_fn: S,
) -> AtomicTextResolution
where
    R: FnMut() -> Option<AtomicClipboardTextSnapshot>,
    S: FnMut(std::time::Duration),
{
    const CORRUPTION_RETRY_BACKOFFS_MS: [u64; 2] = [35, 60];

    let mut current = initial;
    let mut corruption = current.plain_text.as_deref().and_then(|plain| {
        detect_corrupted_windows_plain_text(
            plain,
            current.plain_utf16_le_bytes.as_deref(),
            current.html_raw.as_deref(),
            current.locale_lcid,
        )
    });

    if corruption.is_some() {
        for delay_ms in CORRUPTION_RETRY_BACKOFFS_MS {
            sleep_fn(std::time::Duration::from_millis(delay_ms));
            let Some(next) = reread() else {
                continue;
            };
            let next_corruption = next.plain_text.as_deref().and_then(|plain| {
                detect_corrupted_windows_plain_text(
                    plain,
                    next.plain_utf16_le_bytes.as_deref(),
                    next.html_raw.as_deref(),
                    next.locale_lcid,
                )
            });
            current = next;
            corruption = next_corruption;
            if corruption.is_none() {
                break;
            }
        }
    }

    match corruption {
        None => AtomicTextResolution::Ready {
            plain: current.plain_text,
            html: current.html_raw,
            rtf: current.rtf_raw,
        },
        Some(WindowsPlainTextCorruption::CfHtmlHeaderMisreadAsUtf16 { recovered_html }) => {
            let effective_html = current.html_raw.or(Some(recovered_html));
            if let Some(recovered_plain) = effective_html
                .as_deref()
                .and_then(extract_visible_text_from_html)
            {
                tracing::warn!(
                    reason = "cf_html_utf16_misread",
                    "recovered corrupted Windows clipboard plain text from accompanying CF_HTML"
                );
                AtomicTextResolution::Ready {
                    plain: Some(recovered_plain),
                    html: effective_html,
                    rtf: current.rtf_raw,
                }
            } else {
                tracing::warn!(
                    reason = "cf_html_utf16_misread_unrecoverable",
                    "skipping corrupted Windows clipboard text whose UTF-16LE payload is a CF_HTML header"
                );
                AtomicTextResolution::SkipCorrupted
            }
        }
        Some(WindowsPlainTextCorruption::LocaleLcidMisread {
            lcid,
            html_contradicts,
        }) => {
            if let Some(recovered_plain) = current
                .html_raw
                .as_deref()
                .and_then(extract_visible_text_from_html)
                .filter(|text| Some(text.as_str()) != current.plain_text.as_deref())
            {
                tracing::warn!(
                    reason = "cf_locale_lcid_misread",
                    lcid,
                    "recovered Windows clipboard plain text corrupted by CF_LOCALE bytes from HTML"
                );
                AtomicTextResolution::Ready {
                    plain: Some(recovered_plain),
                    html: current.html_raw,
                    rtf: current.rtf_raw,
                }
            } else if html_contradicts {
                tracing::warn!(
                    reason = "cf_locale_lcid_misread_unrecoverable",
                    lcid,
                    "skipping Windows clipboard entry corrupted by CF_LOCALE bytes"
                );
                AtomicTextResolution::SkipCorrupted
            } else {
                // No contradicting HTML exists: preserve the literal single character copied by the user.
                AtomicTextResolution::Ready {
                    plain: current.plain_text,
                    html: current.html_raw,
                    rtf: current.rtf_raw,
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ClipboardReadOutcome {
    Captured(ClipboardPayload, String),
    Skipped,
    Empty,
    TransientFailure,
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

    #[test]
    fn extract_visible_text_from_html_decodes_cf_html_fragments_and_entities() {
        let cf_html = concat!(
            "Version:0.9\r\n",
            "StartHTML:0000000105\r\n",
            "EndHTML:0000000300\r\n",
            "StartFragment:0000000141\r\n",
            "EndFragment:0000000270\r\n",
            "<html><head><style>.a{color:red}</style></head><body>",
            "<!--StartFragment--><div>Hello &amp; &#x4E2D;&#25991;<br>Line 2</div><!--EndFragment-->",
            "</body></html>"
        );
        assert_eq!(
            extract_visible_text_from_html(cf_html),
            Some("Hello & 中文\nLine 2".to_owned())
        );
    }

    #[test]
    fn detects_and_recovers_cf_html_utf16le_mojibake_without_false_positives() {
        let cf_html_ascii = concat!(
            "Version:0.9\r\n",
            "StartHTML:0000000105\r\n",
            "EndHTML:0000000240\r\n",
            "StartFragment:0000000141\r\n",
            "EndFragment:0000000204\r\n",
            "<html><body><!--StartFragment--><span>Real Copied Text</span><!--EndFragment--></body></html>"
        );
        // Simulate misinterpreting the UTF-8 CF_HTML bytes as UTF-16LE (produces `敖獲潩...`).
        let (pairs, _) = cf_html_ascii.as_bytes().as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|p| u16::from_le_bytes(*p)).collect();
        let mojibake = String::from_utf16_lossy(&units);
        assert!(mojibake.starts_with("敖獲潩"));

        let snap = AtomicClipboardTextSnapshot {
            sequence: Some(42),
            plain_utf16_le_bytes: Some(cf_html_ascii.as_bytes().to_vec()),
            plain_text: Some(mojibake.clone()),
            html_raw: None,
            rtf_raw: None,
            locale_lcid: Some(0x0804),
        };
        let mut retries = 0usize;
        let res = resolve_atomic_text_snapshot(
            snap,
            || {
                retries += 1;
                None
            },
            |_| {},
        );
        assert_eq!(retries, 2);
        match res {
            AtomicTextResolution::Ready { plain, html, .. } => {
                assert_eq!(plain.as_deref(), Some("Real Copied Text"));
                assert!(
                    html.as_deref()
                        .is_some_and(|h| h.contains("Real Copied Text"))
                );
            }
            AtomicTextResolution::SkipCorrupted => {
                panic!("expected lossless recovery from embedded CF_HTML bytes");
            }
        }

        // Genuine plain text that happens to say "Version:0.9\r\nStartHTML:0000000105" in UTF-16LE
        // must NEVER trigger a false positive.
        assert_eq!(
            detect_corrupted_windows_plain_text(cf_html_ascii, None, None, Some(0x0804)),
            None
        );
    }

    #[test]
    fn detects_and_heals_cf_locale_misread_via_retry_or_html_without_blocking_literal_char() {
        // Case 1: Transient CF_LOCALE (0x0804 -> U+0804 `ࠄ`) resolves cleanly on retry #1.
        let transient = AtomicClipboardTextSnapshot {
            sequence: Some(10),
            plain_utf16_le_bytes: Some(vec![0x04, 0x08]),
            plain_text: Some("\u{0804}".to_owned()),
            html_raw: Some(
                "<html><body><!--StartFragment-->你好世界<!--EndFragment--></body></html>"
                    .to_owned(),
            ),
            rtf_raw: None,
            locale_lcid: Some(0x0804),
        };
        let healed_by_retry = resolve_atomic_text_snapshot(
            transient,
            || {
                Some(AtomicClipboardTextSnapshot {
                    sequence: Some(10),
                    plain_utf16_le_bytes: None,
                    plain_text: Some("你好世界".to_owned()),
                    html_raw: Some(
                        "<html><body><!--StartFragment-->你好世界<!--EndFragment--></body></html>"
                            .to_owned(),
                    ),
                    rtf_raw: None,
                    locale_lcid: Some(0x0804),
                })
            },
            |_| {},
        );
        assert!(matches!(
            healed_by_retry,
            AtomicTextResolution::Ready {
                plain: Some(ref p),
                ..
            } if p == "你好世界"
        ));

        // Case 2: Persistent CF_LOCALE misread with contradicting HTML recovers text from HTML.
        let persistent = AtomicClipboardTextSnapshot {
            sequence: Some(11),
            plain_utf16_le_bytes: Some(vec![0x04, 0x08]),
            plain_text: Some("\u{0804}".to_owned()),
            html_raw: Some("<html><body><!--StartFragment-->Kettu chat message<!--EndFragment--></body></html>".to_owned()),
            rtf_raw: None,
            locale_lcid: Some(0x0804),
        };
        let healed_by_html = resolve_atomic_text_snapshot(persistent, || None, |_| {});
        assert!(matches!(
            healed_by_html,
            AtomicTextResolution::Ready {
                plain: Some(ref p),
                ..
            } if p == "Kettu chat message"
        ));

        // Case 3: Persistent zh-CN CF_LOCALE (`0x0804` -> `ࠄ`) without any HTML fallback is
        // refused rather than writing dirty mojibake into history.
        let unrecoverable_zh_locale = AtomicClipboardTextSnapshot {
            sequence: Some(12),
            plain_utf16_le_bytes: Some(vec![0x04, 0x08]),
            plain_text: Some("\u{0804}".to_owned()),
            html_raw: None,
            rtf_raw: None,
            locale_lcid: Some(0x0804),
        };
        assert_eq!(
            resolve_atomic_text_snapshot(unrecoverable_zh_locale, || None, |_| {}),
            AtomicTextResolution::SkipCorrupted
        );

        // Case 4: Ordinary single Chinese/English characters must never be false-positived.
        for literal in ["中", "好", "A", "1"] {
            let normal = AtomicClipboardTextSnapshot {
                sequence: Some(13),
                plain_utf16_le_bytes: None,
                plain_text: Some(literal.to_owned()),
                html_raw: None,
                rtf_raw: None,
                locale_lcid: Some(0x0804),
            };
            assert_eq!(
                resolve_atomic_text_snapshot(normal, || None, |_| {}),
                AtomicTextResolution::Ready {
                    plain: Some(literal.to_owned()),
                    html: None,
                    rtf: None,
                }
            );
        }
    }
}
