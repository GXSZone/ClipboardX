#![allow(unsafe_code)]

//! macOS AppKit `NSPasteboard` clipboard backend (`ClipboardBackend`).
//!
//! Probes `NSPasteboard.generalPasteboard` directly for `changeCount` sequence numbers,
//! password-manager concealed/transient UTIs, and Microsoft Word deferred link-object promises,
//! while delegating multi-format snapshot reads, self-write suppressed writes, and recoverable
//! watcher loops to [`cbx_plat_clipboard`].

#[cfg(target_os = "macos")]
mod objc_ffi;

use std::sync::Arc;

use cbx_model::{ClipboardEventHandler, ClipboardPayload, PlatformError};
use cbx_plat_clipboard::{
    CaptureGate, ClipboardBackend, ClipboardWatchSubscription, ForegroundWindowProbe,
    SelfWriteSuppressor, is_macos_confidential_pasteboard_type, shared_clear_clipboard,
    shared_read_payload_snapshot, shared_write_clipboard_payload, start_standard_clipboard_watcher,
};

/// Native macOS pasteboard UTI carrying raw PNG image data.
pub const MACOS_NATIVE_PNG_UTI: &str = "public.png";

/// Microsoft Word pasteboard type advertised for bookmarked or cross-referenced selections.
pub const MICROSOFT_WORD_LINK_SOURCE_TYPE: &str = "com.microsoft.Link-Source";

/// Microsoft Word companion pasteboard type paired with [`MICROSOFT_WORD_LINK_SOURCE_TYPE`] on
/// deferred image/PDF promises whose eager materialization deadlocks Word.
pub const MICROSOFT_WORD_OBJECT_LINK_TYPE: &str = "com.microsoft.ObjectLink";

/// Returns `true` when `types` contains both `com.microsoft.Link-Source` and
/// `com.microsoft.ObjectLink`, signaling a deferred Word link object whose image promise
/// must not be materialized eagerly.
pub fn has_deferred_word_link_object_types(types: &[&str]) -> bool {
    let mut has_link_source = false;
    let mut has_object_link = false;
    for raw in types {
        let ty = raw.trim();
        if ty == MICROSOFT_WORD_LINK_SOURCE_TYPE {
            has_link_source = true;
        } else if ty == MICROSOFT_WORD_OBJECT_LINK_TYPE {
            has_object_link = true;
        }
        if has_link_source && has_object_link {
            return true;
        }
    }
    false
}

/// Returns `true` when any pasteboard UTI in `types` matches a known macOS confidential or
/// transient password-manager marker.
pub fn has_any_confidential_pasteboard_type(types: &[&str]) -> bool {
    types
        .iter()
        .any(|ty| is_macos_confidential_pasteboard_type(ty))
}

/// macOS `NSPasteboard` backend implementing [`ClipboardBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosClipboardBackend;

impl MacosClipboardBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl ClipboardBackend for MacosClipboardBackend {
    fn sequence_number(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            objc_ffi::general_pasteboard_change_count()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn has_confidential_marker(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            let owned = objc_ffi::read_general_pasteboard_types();
            let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
            has_any_confidential_pasteboard_type(&refs)
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn has_deferred_word_link_object(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            let owned = objc_ffi::read_general_pasteboard_types();
            let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
            has_deferred_word_link_object_types(&refs)
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn native_png_format_name(&self) -> &'static str {
        MACOS_NATIVE_PNG_UTI
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        shared_read_payload_snapshot(self)
    }

    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        suppressor: &SelfWriteSuppressor,
    ) -> Result<(), PlatformError> {
        shared_write_clipboard_payload(self, payload, suppressor)
    }

    fn clear(&self, suppressor: &SelfWriteSuppressor) -> Result<(), PlatformError> {
        shared_clear_clipboard(self, suppressor)
    }

    fn start_watcher(
        &self,
        gate: CaptureGate,
        suppressor: SelfWriteSuppressor,
        foreground_probe: ForegroundWindowProbe,
        on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
        start_standard_clipboard_watcher(
            Arc::new(*self),
            gate,
            suppressor,
            foreground_probe,
            on_event,
        )
    }
}

#[cfg(test)]
mod tests {
    use cbx_plat_clipboard::MACOS_CONFIDENTIAL_PASTEBOARD_TYPES;

    use super::*;

    #[test]
    fn deferred_word_link_object_detection_requires_both_microsoft_types() {
        assert!(!has_deferred_word_link_object_types(&[]));
        assert!(!has_deferred_word_link_object_types(&[
            "public.utf8-plain-text",
            "public.rtf",
            "public.png",
        ]));
        assert!(!has_deferred_word_link_object_types(&[
            MICROSOFT_WORD_LINK_SOURCE_TYPE,
            "public.utf8-plain-text",
        ]));
        assert!(!has_deferred_word_link_object_types(&[
            MICROSOFT_WORD_OBJECT_LINK_TYPE,
            "com.adobe.pdf",
        ]));
        assert!(!has_deferred_word_link_object_types(&[
            MICROSOFT_WORD_LINK_SOURCE_TYPE,
            MICROSOFT_WORD_LINK_SOURCE_TYPE,
        ]));
        assert!(has_deferred_word_link_object_types(&[
            "public.utf8-plain-text",
            MICROSOFT_WORD_LINK_SOURCE_TYPE,
            "com.adobe.pdf",
            MICROSOFT_WORD_OBJECT_LINK_TYPE,
        ]));
        assert!(has_deferred_word_link_object_types(&[
            " com.microsoft.ObjectLink ",
            "com.microsoft.Link-Source",
        ]));
    }

    #[test]
    fn confidential_pasteboard_uti_table_and_native_png_format_match_macos_contract() {
        for uti in MACOS_CONFIDENTIAL_PASTEBOARD_TYPES {
            assert!(has_any_confidential_pasteboard_type(&[
                "public.utf8-plain-text",
                uti,
            ]));
        }
        assert!(!has_any_confidential_pasteboard_type(&[
            "public.utf8-plain-text",
            "public.html",
            "public.png",
        ]));

        let backend = MacosClipboardBackend::new();
        assert_eq!(backend.native_png_format_name(), "public.png");
    }
}
