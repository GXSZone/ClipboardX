//! HTML and RTF clipboard payload normalization, visible-text extraction, single-`<img>` shell
//! classification, and byte-budget guards.

/// Hard byte ceiling (`16 MiB`) for text, HTML, and RTF clipboard payloads so huge spreadsheet
/// or document selections cannot stall the watcher thread or bloat SQLite.
pub const MAX_CLIP_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Upper bound on single-line plain text length treated as auxiliary `alt`/filename metadata
/// alongside a pure single-`<img>` HTML wrapper copied from a browser.
const MAX_IMAGE_SHELL_ALT_CHARS: usize = 120;

#[derive(Debug, Default, PartialEq, Eq)]
struct SingleImageHtmlShell {
    src: Option<String>,
    alt: Option<String>,
    title: Option<String>,
}

pub(crate) const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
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
/// boilerplate comments/tags with zero visible text outside tags and no table markup.
fn extract_single_image_html_shell(html: &str) -> Option<SingleImageHtmlShell> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut img_count = 0usize;
    let mut shell = SingleImageHtmlShell::default();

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

/// Decides whether simultaneous `Text + (HTML | RTF)` clipboard representations should take
/// precedence over an accompanying `Image` representation.
pub fn prefer_rich_text_over_image(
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
/// before writing HTML back to the OS clipboard so headers are never double-wrapped on round-trip.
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

pub(crate) fn is_cf_html_header_line(line: &str) -> bool {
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
    Some(&body[content_start..content_start + rel_end])
}

pub(crate) fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

pub(crate) fn apply_text_budget(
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
/// `<head>`/`<style>`/`<script>`/`<title>` blocks, and ignorable whitespace entities.
pub fn has_substantive_html(html: &str) -> bool {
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

/// Returns `true` when `rtf` contains visible non-whitespace text after stripping RTF control
/// words, braces, and metadata destination groups (`\fonttbl`, `\colortbl`, `\*`, etc.).
pub fn has_substantive_rtf(rtf: &str) -> bool {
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

/// Extracts readable plain text from an HTML snippet or Windows `CF_HTML` payload while preserving
/// block/line breaks and decoding named and numeric HTML entities.
pub fn extract_visible_text_from_html(html: &str) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_copy_image_single_img_html_shells_yield_to_image_payload() {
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
        assert!(!prefer_rich_text_over_image(
            Some("Hero Banner"),
            Some(chrome_html),
            None,
            true,
        ));
        assert!(prefer_rich_text_over_image(
            Some("https://cdn.example.com/assets/hero.png?w=1200"),
            Some(chrome_html),
            None,
            false,
        ));
    }

    #[test]
    fn mixed_rich_text_selections_spreadsheets_and_rtf_stay_rich_text() {
        assert!(prefer_rich_text_over_image(
            Some("A1\tB1\n10\t20"),
            Some("<table><tr><td>A1</td><td>B1</td></tr></table>"),
            None,
            true,
        ));
        let figure_html = "<figure><img src=\"https://example.com/a.png\"><figcaption>图 1：系统架构</figcaption></figure>";
        assert!(prefer_rich_text_over_image(
            Some("图 1：系统架构"),
            Some(figure_html),
            None,
            true,
        ));
        assert!(prefer_rich_text_over_image(
            Some("Styled title"),
            Some("<img src=\"https://example.com/a.png\">"),
            Some(r"{\rtf1\ansi Styled title}"),
            true,
        ));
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

        let double_wrapped = format!(
            "Version:0.9\r\nStartHTML:0000000097\r\nEndHTML:0000000500\r\nStartFragment:0000000133\r\nEndFragment:0000000460\r\n<html><body><!--StartFragment-->{cf_html}<!--EndFragment--></body></html>"
        );
        assert_eq!(
            normalize_html_for_clipboard_write(&double_wrapped),
            "<b>Hello &amp; <i>World</i></b>"
        );

        let plain_html = "<p>Version:0.9 StartHTML:0000000105</p>";
        assert_eq!(normalize_html_for_clipboard_write(plain_html), plain_html);
    }

    #[test]
    fn extract_visible_text_and_ghost_detection_handle_html_and_rtf() {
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

        let ghost_html = "<html><head><style>body { color: red; }</style></head><body><!--StartFragment--><p>&nbsp;  </p><br><!--EndFragment--></body></html>";
        assert!(!has_substantive_html(ghost_html));
        assert!(has_substantive_html("<div><b>Hello</b></div>"));

        let ghost_rtf = r"{\rtf1\ansi\deff0 {\fonttbl{\f0 Arial;}} {\colortbl;\red0\green0\blue0;} \par \tab \'20 \'a0 }";
        assert!(!has_substantive_rtf(ghost_rtf));
        assert!(has_substantive_rtf(r"{\rtf1\ansi Hello}"));
        assert!(has_substantive_rtf(r"{\rtf1\ansi \u20013?}"));
    }
}
