//! Windows OLE drag payload encoders (`CF_UNICODETEXT`, `CF_TEXT`, `CF_OEMTEXT`,
//! `UniformResourceLocatorW`, `CF_HDROP`, and temporary PNG staging).

use std::path::{Path, PathBuf};

use cbx_plat_drag::NativeDragData;

pub(crate) const CF_TEXT: u16 = 1;
pub(crate) const CF_OEMTEXT: u16 = 7;
pub(crate) const CF_UNICODETEXT: u16 = 13;
pub(crate) const CF_HDROP: u16 = 15;
pub(crate) const DROPEFFECT_COPY: u32 = 1;
pub(crate) const DROPEFFECT_MOVE: u32 = 2;
pub(crate) const DROPEFFECT_LINK: u32 = 4;

/// Byte length ceiling above which text drag omits legacy code-page conversions so startup stays instant.
pub(crate) const OLE_ANSI_TEXT_MAX_BYTES: usize = 512 * 1024;

pub(crate) const fn should_include_legacy_ansi_formats(byte_len: usize) -> bool {
    byte_len <= OLE_ANSI_TEXT_MAX_BYTES
}

pub(crate) fn is_http_url(text: &str) -> bool {
    let trimmed = text.trim();
    (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && !trimmed.chars().any(char::is_whitespace)
}

/// Encodes UTF-8 text as NUL-terminated UTF-16LE bytes for `CF_UNICODETEXT`.
pub(crate) fn encode_unicode_text(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((text.len() + 1) * 2);
    for unit in text.encode_utf16() {
        if unit != 0 {
            out.extend_from_slice(&unit.to_le_bytes());
        }
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Encodes local file paths into a Windows `DROPFILES` + double-NUL UTF-16LE payload for `CF_HDROP`.
pub(crate) fn encode_drop_files(paths: &[PathBuf]) -> Vec<u8> {
    // DROPFILES header (20 bytes): pFiles=20, pt=(0,0), fNC=0, fWide=1.
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    for path in paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        let s = path.to_string_lossy();
        for unit in s.encode_utf16() {
            if unit != 0 {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Stages an in-memory PNG payload into a sanitized temporary file for `CF_HDROP` drag-out.
pub fn stage_temp_drag_png(png_bytes: &[u8], suggested_name: &str) -> std::io::Result<PathBuf> {
    let clean: String = suggested_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let filename = if clean.is_empty() {
        format!("clipboardx_drag_{}.png", std::process::id())
    } else if Path::new(&clean).extension().is_none() {
        format!("{clean}.png")
    } else {
        clean
    };
    let path = std::env::temp_dir().join(filename);
    std::fs::write(&path, png_bytes)?;
    Ok(path)
}

#[cfg(windows)]
pub(crate) mod win_entries {
    use std::ptr::null_mut;

    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::core::PCWSTR;

    use super::*;

    const CP_ACP: u32 = 0;
    const CP_OEMCP: u32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WideCharToMultiByte(
            code_page: u32,
            dw_flags: u32,
            lp_wide_char_str: *const u16,
            cch_wide_char: i32,
            lp_multi_byte_str: *mut u8,
            cb_multi_byte: i32,
            lp_default_char: *const u8,
            lp_used_default_char: *mut i32,
        ) -> i32;
    }

    pub(crate) struct OleDragPayload {
        pub(crate) primary_cf: u16,
        pub(crate) entries: Vec<(u16, Vec<u8>)>,
        pub(crate) allowed_effects: u32,
    }

    fn register_clipboard_format_ascii(name: &str) -> Option<u16> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 string.
        let id = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
        u16::try_from(id).ok().filter(|&v| v != 0)
    }

    fn encode_codepage_text(text: &str, code_page: u32) -> Vec<u8> {
        let wide: Vec<u16> = text.encode_utf16().filter(|&u| u != 0).collect();
        if wide.is_empty() {
            return vec![0];
        }
        // SAFETY: Queries required code-page byte count for valid `wide` UTF-16 slice.
        let needed = unsafe {
            WideCharToMultiByte(
                code_page,
                0,
                wide.as_ptr(),
                wide.len() as i32,
                null_mut(),
                0,
                std::ptr::null(),
                null_mut(),
            )
        };
        if needed > 0 {
            let mut out = vec![0u8; needed as usize + 1];
            // SAFETY: `out` has capacity `needed + 1` bytes with trailing NUL preserved.
            let written = unsafe {
                WideCharToMultiByte(
                    code_page,
                    0,
                    wide.as_ptr(),
                    wide.len() as i32,
                    out.as_mut_ptr(),
                    needed,
                    std::ptr::null(),
                    null_mut(),
                )
            };
            if written > 0 {
                out.truncate(written as usize);
                out.push(0);
                return out;
            }
        }
        let mut fallback: Vec<u8> = text.bytes().filter(|&b| b != 0).collect();
        fallback.push(0);
        fallback
    }

    pub(crate) fn encode_cf_text(text: &str) -> Vec<u8> {
        encode_codepage_text(text, CP_ACP)
    }

    fn encode_cf_oemtext(text: &str) -> Vec<u8> {
        encode_codepage_text(text, CP_OEMCP)
    }

    pub(crate) fn build_ole_entries(data: &NativeDragData) -> Option<OleDragPayload> {
        let cf_preferred = register_clipboard_format_ascii("Preferred DropEffect");
        match data {
            NativeDragData::Text(text) => {
                if text.is_empty() {
                    return None;
                }
                let mut entries = vec![(CF_UNICODETEXT, encode_unicode_text(text))];
                if should_include_legacy_ansi_formats(text.len()) {
                    entries.push((CF_TEXT, encode_cf_text(text)));
                    entries.push((CF_OEMTEXT, encode_cf_oemtext(text)));
                }
                let mut allowed_effects = DROPEFFECT_COPY | DROPEFFECT_MOVE;
                let trimmed = text.trim();
                if is_http_url(trimmed) {
                    if let Some(cf_url_w) =
                        register_clipboard_format_ascii("UniformResourceLocatorW")
                    {
                        entries.push((cf_url_w, encode_unicode_text(trimmed)));
                    }
                    if let Some(cf_url_a) =
                        register_clipboard_format_ascii("UniformResourceLocator")
                    {
                        entries.push((cf_url_a, encode_cf_text(trimmed)));
                    }
                    allowed_effects |= DROPEFFECT_LINK;
                }
                if let Some(cf_pref) = cf_preferred {
                    entries.push((cf_pref, DROPEFFECT_COPY.to_le_bytes().to_vec()));
                }
                Some(OleDragPayload {
                    primary_cf: CF_UNICODETEXT,
                    entries,
                    allowed_effects,
                })
            }
            NativeDragData::Files(paths) => {
                if paths.iter().all(|p| p.as_os_str().is_empty()) {
                    return None;
                }
                let mut entries = vec![(CF_HDROP, encode_drop_files(paths))];
                if let Some(cf_pref) = cf_preferred {
                    entries.push((cf_pref, DROPEFFECT_COPY.to_le_bytes().to_vec()));
                }
                Some(OleDragPayload {
                    primary_cf: CF_HDROP,
                    entries,
                    allowed_effects: DROPEFFECT_COPY,
                })
            }
            NativeDragData::ImagePng {
                png_bytes,
                suggested_file_name,
            } => {
                if png_bytes.is_empty() {
                    return None;
                }
                let staged = stage_temp_drag_png(png_bytes, suggested_file_name).ok()?;
                let mut entries = vec![(CF_HDROP, encode_drop_files(&[staged]))];
                if let Some(cf_pref) = cf_preferred {
                    entries.push((cf_pref, DROPEFFECT_COPY.to_le_bytes().to_vec()));
                }
                Some(OleDragPayload {
                    primary_cf: CF_HDROP,
                    entries,
                    allowed_effects: DROPEFFECT_COPY,
                })
            }
        }
    }
}
