//! Pure MIME encoding shared by the Wayland source, Portal, and GNOME bridge.

use cbx_domain::{
    ClipboardPayload, ClipboardWriteBatch, MAX_SINGLE_NATIVE_FORMAT_BYTES,
    MAX_TOTAL_NATIVE_BATCH_BYTES, OsKind,
};
use cbx_platform_shared::{
    LINUX_KDE_PASSWORD_MANAGER_HINT_TARGET, LINUX_KDE_PASSWORD_MANAGER_HINT_VALUE,
    encode_gnome_copied_files_paths, encode_uri_list_paths, is_forbidden_native_raw_format,
    normalize_html_for_clipboard_write,
};

/// Terminal reason reported when a native Wayland data-control watcher thread exits.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeWatchExitReason {
    /// Stopped explicitly by the caller via `stop()` / `Drop`.
    Stopped,
    /// Compositor revoked the data-control device via `finished` event.
    Finished,
    /// Wayland socket hangup, read error, or `poll(2)` I/O failure.
    SocketError,
    /// Wayland wire framing error or `wl_display.error` protocol abort.
    ProtocolError,
}

/// Builds the complete ordered MIME -> bytes table to offer atomically on a single Wayland
/// data-control source, including `x-kde-passwordManagerHint` when `confidential` is `true`.
pub fn build_wayland_source_mime_entries(
    payload: &ClipboardPayload,
    confidential: bool,
) -> Vec<(String, Vec<u8>)> {
    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(6);
    match payload {
        ClipboardPayload::Text { plain } => {
            let bytes = plain.as_bytes().to_vec();
            entries.push(("text/plain;charset=utf-8".to_owned(), bytes.clone()));
            entries.push(("text/plain".to_owned(), bytes.clone()));
            entries.push(("UTF8_STRING".to_owned(), bytes));
        }
        ClipboardPayload::RichText { plain, html, rtf } => {
            if let Some(h) = html {
                let clean = normalize_html_for_clipboard_write(h);
                if !clean.is_empty() {
                    entries.push(("text/html".to_owned(), clean.into_bytes()));
                }
            }
            if let Some(r) = rtf
                && !r.is_empty()
            {
                entries.push(("text/rtf".to_owned(), r.as_bytes().to_vec()));
            }
            let bytes = plain.as_bytes().to_vec();
            entries.push(("text/plain;charset=utf-8".to_owned(), bytes.clone()));
            entries.push(("text/plain".to_owned(), bytes.clone()));
            entries.push(("UTF8_STRING".to_owned(), bytes));
        }
        ClipboardPayload::Image { png_bytes, .. } => {
            entries.push(("image/png".to_owned(), png_bytes.clone()));
        }
        ClipboardPayload::Files { paths } => {
            let uri_list = encode_uri_list_paths(paths);
            entries.push(("text/uri-list".to_owned(), uri_list.into_bytes()));
        }
    }
    if confidential {
        entries.push((
            LINUX_KDE_PASSWORD_MANAGER_HINT_TARGET.to_owned(),
            LINUX_KDE_PASSWORD_MANAGER_HINT_VALUE.to_vec(),
        ));
    }
    entries
}

/// Builds the full ordered MIME -> bytes table for a multi-format [`ClipboardWriteBatch`],
/// combining canonical payload representations, optional staged image file URIs, safe Linux
/// native formats within size budgets, and `x-kde-passwordManagerHint` for confidential writes.
pub(crate) fn build_wayland_source_batch_mime_entries(
    batch: &ClipboardWriteBatch,
) -> Vec<(String, Vec<u8>)> {
    let mut entries =
        build_wayland_source_mime_entries(&batch.primary, batch.sensitivity.is_confidential());
    let mut seen: Vec<String> = entries.iter().map(|(m, _)| m.clone()).collect();

    if !batch.staged_file_paths.is_empty() && !seen.iter().any(|m| m == "text/uri-list") {
        let uri_list = encode_uri_list_paths(&batch.staged_file_paths);
        if !uri_list.is_empty() {
            entries.push(("text/uri-list".to_owned(), uri_list.into_bytes()));
            seen.push("text/uri-list".to_owned());
        }
        let gnome_files = encode_gnome_copied_files_paths(&batch.staged_file_paths);
        if !gnome_files.is_empty() && !seen.iter().any(|m| m == "x-special/gnome-copied-files") {
            entries.push(("x-special/gnome-copied-files".to_owned(), gnome_files));
            seen.push("x-special/gnome-copied-files".to_owned());
        }
    }

    let mut total_native_bytes = 0usize;
    for nf in &batch.native_formats {
        if nf.os_kind != OsKind::Linux {
            continue;
        }
        let mime = nf.format_name.trim();
        if mime.is_empty()
            || nf.bytes.is_empty()
            || nf.bytes.len() > MAX_SINGLE_NATIVE_FORMAT_BYTES
            || is_forbidden_native_raw_format(mime)
            || seen.iter().any(|prev| prev.eq_ignore_ascii_case(mime))
        {
            continue;
        }
        let Some(next_total) = total_native_bytes.checked_add(nf.bytes.len()) else {
            continue;
        };
        if next_total > MAX_TOTAL_NATIVE_BATCH_BYTES {
            continue;
        }
        total_native_bytes = next_total;
        seen.push(mime.to_owned());
        entries.push((mime.to_owned(), nf.bytes.clone()));
    }
    entries
}
