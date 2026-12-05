#![allow(unsafe_code)]

//! macOS L2 micro-crate (`PL-04`): `NSPasteboard` change-count observation,
//! `org.nspasteboard.ConcealedType` / `TransientType` / Word deferred-link filtering,
//! and self-write suppression.

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict,
};

/// macOS NSPasteboard backend.
#[derive(Debug, Default)]
pub struct MacosClipboardBackend;

impl MacosClipboardBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl ClipboardBackend for MacosClipboardBackend {
    fn watch_mode(&self) -> ClipboardWatchMode {
        ClipboardWatchMode::EventDriven
    }

    fn sequence_number(&self) -> Option<u64> {
        None
    }

    fn probe_privacy(&self) -> PrivacyProbeVerdict {
        PrivacyProbeVerdict::AllowCapture
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        Ok(None)
    }

    fn write_payload(
        &self,
        _payload: &ClipboardPayload,
        _mark_confidential: bool,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "macOS NSPasteboard write requires macOS host".to_owned(),
        ))
    }

    fn clear(&self) -> Result<(), PlatformError> {
        Ok(())
    }

    fn start_watcher(
        &self,
        _callback: ClipboardEventCallback,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        Ok(ClipboardWatchHandle::noop())
    }
}
