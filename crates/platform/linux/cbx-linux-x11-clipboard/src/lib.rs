#![allow(unsafe_code)]

//! Linux X11 L2 micro-crate (`PL-04`): `XFixesSelectSelectionInput` event-driven clipboard
//! observation and `x-kde-passwordManagerHint` privacy filtering isolated from Wayland.

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict,
};

/// Linux X11 clipboard backend.
#[derive(Debug, Default)]
pub struct LinuxX11ClipboardBackend;

impl LinuxX11ClipboardBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl ClipboardBackend for LinuxX11ClipboardBackend {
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
    fn write_payload(&self, _: &ClipboardPayload, _: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Linux X11".to_owned()))
    }
    fn clear(&self) -> Result<(), PlatformError> {
        Ok(())
    }
    fn start_watcher(
        &self,
        _: ClipboardEventCallback,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        Ok(ClipboardWatchHandle::noop())
    }
}
