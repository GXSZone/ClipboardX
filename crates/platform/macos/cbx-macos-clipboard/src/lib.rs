#![allow(unsafe_code)]

//! macOS `NSPasteboard` change-count acceleration, concealed/transient password-manager marker
//! probing, Microsoft Word deferred-link protection, multi-format read/write, and self-write
//! loop suppression.

mod privacy;

#[cfg(target_os = "macos")]
mod pasteboard;

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict,
};

pub use privacy::{
    MACOS_CONFIDENTIAL_PASTEBOARD_TYPES, MAX_CLIP_TEXT_BYTES, MAX_IMAGE_DECODE_DIMENSION,
    MAX_IMAGE_DECODE_PIXELS, MICROSOFT_WORD_LINK_SOURCE_TYPE, MICROSOFT_WORD_OBJECT_LINK_TYPE,
    classify_pasteboard_types, dimensions_within_decode_budget,
    has_deferred_word_link_object_types, is_macos_confidential_pasteboard_type,
    read_png_ihdr_dimensions, truncate_utf8_bytes,
};

/// macOS `NSPasteboard` clipboard and privacy probe backend.
#[derive(Debug, Default)]
pub struct MacosClipboardBackend {
    last_self_write_seq: Arc<AtomicU64>,
}

impl MacosClipboardBackend {
    pub fn new() -> Self {
        Self {
            last_self_write_seq: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl ClipboardBackend for MacosClipboardBackend {
    fn watch_mode(&self) -> ClipboardWatchMode {
        ClipboardWatchMode::EventDriven
    }

    fn sequence_number(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            pasteboard::sequence_number()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn probe_privacy(&self) -> PrivacyProbeVerdict {
        #[cfg(target_os = "macos")]
        {
            pasteboard::probe_privacy()
        }
        #[cfg(not(target_os = "macos"))]
        {
            PrivacyProbeVerdict::AllowCapture
        }
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            pasteboard::read_snapshot()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(None)
        }
    }

    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        mark_confidential: bool,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            pasteboard::write_payload(payload, mark_confidential, &self.last_self_write_seq)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (payload, mark_confidential, &self.last_self_write_seq);
            Err(PlatformError::Unsupported(
                "macOS NSPasteboard write requires macOS host".to_owned(),
            ))
        }
    }

    fn clear(&self) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            pasteboard::clear(&self.last_self_write_seq)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(())
        }
    }

    fn start_watcher(
        &self,
        callback: ClipboardEventCallback,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            pasteboard::start_watcher(callback, Arc::clone(&self.last_self_write_seq))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback;
            Ok(ClipboardWatchHandle::noop())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_backend_reports_event_driven_mode() {
        let backend = MacosClipboardBackend::new();
        assert_eq!(backend.watch_mode(), ClipboardWatchMode::EventDriven);
        assert!(is_macos_confidential_pasteboard_type(
            "org.nspasteboard.ConcealedType"
        ));
    }
}
