//! Graceful `wl-paste` / `wl-copy` CLI fallback helpers and URI-list codecs for Wayland sessions.

/// Parses `wl-paste --list-types` stdout into normalized non-empty MIME type names.
pub fn parse_mime_type_list(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes an RFC 8089 `file://` URI into a local path string.
fn decode_file_uri(uri: &str) -> Option<String> {
    let rest = uri.trim().strip_prefix("file://")?;
    let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
    if path_part.is_empty() {
        return None;
    }
    let bytes = path_part.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            decoded.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(decoded).ok()
}

/// Parses an RFC 2483 `text/uri-list` payload into local filesystem paths.
pub fn parse_uri_list_paths(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(decode_file_uri)
        .collect()
}

/// Encodes local filesystem paths as RFC 2483 `text/uri-list` for `wl-copy --type text/uri-list`.
pub fn encode_uri_list_for_wayland(paths: &[String]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push_str("file://");
        for &b in trimmed.as_bytes() {
            let keep =
                b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
            if keep {
                out.push(char::from(b));
            } else {
                out.push('%');
                out.push(char::from(HEX[(b >> 4) as usize]));
                out.push(char::from(HEX[(b & 0x0F) as usize]));
            }
        }
        out.push_str("\r\n");
    }
    out
}

#[cfg(target_os = "linux")]
pub mod cli {
    use std::io::Write;
    use std::process::{Command, Stdio};

    use cbx_model::{ClipboardPayload, PlatformError};

    use crate::privacy::{dimensions_within_decode_budget, read_png_ihdr_dimensions};

    use super::{encode_uri_list_for_wayland, parse_mime_type_list, parse_uri_list_paths};

    pub fn list_types() -> Option<Vec<String>> {
        let out = Command::new("wl-paste")
            .arg("--list-types")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        Some(parse_mime_type_list(&String::from_utf8_lossy(&out.stdout)))
    }

    pub fn read_mime(mime: &str) -> Option<Vec<u8>> {
        let out = Command::new("wl-paste")
            .args(["--no-newline", "--type", mime])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)
    }

    pub fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
        let Some(types) = list_types() else {
            return Ok(None);
        };
        if types.iter().any(|t| t == "text/uri-list")
            && let Some(bytes) = read_mime("text/uri-list")
        {
            let paths = parse_uri_list_paths(&String::from_utf8_lossy(&bytes));
            if !paths.is_empty() {
                return Ok(Some(ClipboardPayload::Files { paths }));
            }
        }
        if types.iter().any(|t| t == "image/png")
            && let Some(raw_png) = read_mime("image/png")
            && let Some((w, h)) = read_png_ihdr_dimensions(&raw_png)
            && dimensions_within_decode_budget(w, h)
        {
            return Ok(Some(ClipboardPayload::Image {
                png_bytes: raw_png,
                width: w,
                height: h,
            }));
        }
        let html = types
            .iter()
            .any(|t| t == "text/html")
            .then(|| read_mime("text/html"))
            .flatten()
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        let rtf = types
            .iter()
            .any(|t| t == "text/rtf")
            .then(|| read_mime("text/rtf"))
            .flatten()
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        if let Some(plain_bytes) =
            read_mime("text/plain;charset=utf-8").or_else(|| read_mime("text/plain"))
        {
            let plain = String::from_utf8_lossy(&plain_bytes).into_owned();
            if html.is_some() || rtf.is_some() {
                return Ok(Some(ClipboardPayload::RichText { plain, html, rtf }));
            }
            if !plain.is_empty() {
                return Ok(Some(ClipboardPayload::Text { plain }));
            }
        }
        Ok(None)
    }

    fn pipe_to_wl_copy(mime: Option<&str>, data: &[u8]) -> Result<(), PlatformError> {
        let mut cmd = Command::new("wl-copy");
        if let Some(m) = mime {
            cmd.args(["--type", m]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| PlatformError::Clipboard(format!("spawn wl-copy failed: {err}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(data).map_err(|err| {
                PlatformError::Clipboard(format!("write payload to wl-copy failed: {err}"))
            })?;
        }
        let status = child
            .wait()
            .map_err(|err| PlatformError::Clipboard(format!("wait wl-copy failed: {err}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Clipboard(format!(
                "wl-copy exited with status {status}"
            )))
        }
    }

    pub fn write_payload(payload: &ClipboardPayload) -> Result<(), PlatformError> {
        match payload {
            ClipboardPayload::Text { plain } => {
                pipe_to_wl_copy(Some("text/plain;charset=utf-8"), plain.as_bytes())
            }
            ClipboardPayload::RichText { plain, html, rtf } => {
                if let Some(h) = html {
                    pipe_to_wl_copy(Some("text/html"), h.as_bytes())
                } else if let Some(r) = rtf {
                    pipe_to_wl_copy(Some("text/rtf"), r.as_bytes())
                } else {
                    pipe_to_wl_copy(Some("text/plain;charset=utf-8"), plain.as_bytes())
                }
            }
            ClipboardPayload::Image { png_bytes, .. } => {
                pipe_to_wl_copy(Some("image/png"), png_bytes)
            }
            ClipboardPayload::Files { paths } => {
                let encoded = encode_uri_list_for_wayland(paths);
                pipe_to_wl_copy(Some("text/uri-list"), encoded.as_bytes())
            }
        }
    }

    pub fn clear() -> Result<(), PlatformError> {
        let status = Command::new("wl-copy")
            .arg("--clear")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|err| PlatformError::Clipboard(format!("wl-copy --clear failed: {err}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Clipboard(format!(
                "wl-copy --clear exited with status {status}"
            )))
        }
    }
}
