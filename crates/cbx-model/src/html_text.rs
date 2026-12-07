//! Pure-safe HTML clipboard header stripping and visible plain-text extraction.
//!
//! Shared across OS clipboard capture contracts and core engine ingestion/paste fallbacks
//! without external HTML parser dependencies.

/// Strips Windows `CF_HTML` metadata headers (`Version:0.9`, `StartHTML:`, `EndHTML:`, etc.)
/// before writing HTML back to the OS clipboard or extracting visible text so headers are never
/// double-wrapped on round-trip.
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

/// Returns `true` when `line` matches a standard Windows `CF_HTML` header key-value entry.
pub fn is_cf_html_header_line(line: &str) -> bool {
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
    fn extracts_visible_text_from_cf_html_and_skips_image_only_shells() {
        let cf_html = concat!(
            "Version:0.9\r\n",
            "StartHTML:0000000105\r\n",
            "EndHTML:0000000300\r\n",
            "StartFragment:0000000141\r\n",
            "EndFragment:0000000270\r\n",
            "<html><head><style>.a{color:red}</style></head><body>",
            "<!--StartFragment--><p>Hello <b>World</b></p><div>Line &amp; 2</div><!--EndFragment-->",
            "</body></html>"
        );
        assert_eq!(
            extract_visible_text_from_html(cf_html),
            Some("Hello World\nLine & 2".to_owned())
        );
        assert_eq!(
            extract_visible_text_from_html("<img src=\"https://example.com/a.png\" alt=\"hero\"/>"),
            None
        );
    }
}
