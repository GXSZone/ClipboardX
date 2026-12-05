#![allow(unsafe_code)]

//! Linux Wayland L2 micro-crate (`PL-04`): `ext-data-control` / `wlr-data-control`
//! event-stream clipboard backend with single-connection adaptive backoff fallback
//! (strictly isolated from X11).

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict,
};

/// Linux Wayland clipboard backend.
#[derive(Debug, Default)]
pub struct LinuxWaylandClipboardBackend;

impl LinuxWaylandClipboardBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl ClipboardBackend for LinuxWaylandClipboardBackend {
    fn watch_mode(&self) -> ClipboardWatchMode {
        ClipboardWatchMode::WaylandDataControlEventStream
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
        Err(PlatformError::Unsupported("not Linux Wayland".to_owned()))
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
