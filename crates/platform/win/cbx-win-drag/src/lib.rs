#![allow(unsafe_code)]

//! Windows OLE `DoDragDrop` native drag-out backend (`CF_UNICODETEXT`, `CF_TEXT`, `CF_OEMTEXT`,
//! `UniformResourceLocatorW`, `CF_HDROP`, and temporary PNG staging).

mod ole_com;
mod ole_payload;

use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};

pub use ole_com::is_native_drag_active;
pub use ole_payload::{
    CF_HDROP, CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK,
    DROPEFFECT_MOVE, OLE_ANSI_TEXT_MAX_BYTES, encode_drop_files, encode_unicode_text, is_http_url,
    should_include_legacy_ansi_formats, stage_temp_drag_png,
};

/// Windows OLE native drag-out backend.
#[derive(Debug, Default)]
pub struct WinDragBackend;

impl WinDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl NativeDragBackend for WinDragBackend {
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome {
        ole_com::start_ole_drag(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_drag_payloads_cancel_safely() {
        let backend = WinDragBackend::new();
        let expected = if cfg!(windows) {
            NativeDragOutcome::Cancelled
        } else {
            NativeDragOutcome::Unsupported
        };
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Text(String::new())),
            expected
        );
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Files(Vec::new())),
            expected
        );
        assert!(is_http_url("https://example.com"));
        assert!(!is_http_url("not a url"));
        assert!(should_include_legacy_ansi_formats(1024));
        assert!(!should_include_legacy_ansi_formats(
            OLE_ANSI_TEXT_MAX_BYTES + 1
        ));
        assert_eq!(encode_unicode_text("A"), vec![b'A', 0, 0, 0]);
        assert!(encode_drop_files(&[std::path::PathBuf::from("a.txt")]).len() > 20);
    }
}
