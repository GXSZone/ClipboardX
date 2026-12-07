#![forbid(unsafe_code)]

//! Pure-safe Linux Wayland [`ClipboardBackend`] implementation.
//!
//! Uses `"image/png"` raw buffer reads without pre-probing `ContentFormat::Other`, delegates
//! snapshot reading, writing, and clearing to `cbx-plat-clipboard`, and drives background change
//! detection through [`cbx_plat_clipboard::start_wayland_polling_clipboard_watcher`] with adaptive
//! stationary-image throttling and `resume_baseline_epoch` resynchronization.

use std::sync::Arc;

use cbx_model::{ClipboardEventHandler, ClipboardPayload, PlatformError};
use cbx_plat_clipboard::{
    CaptureGate, ClipboardBackend, ClipboardWatchSubscription, ForegroundWindowProbe,
    SelfWriteSuppressor, shared_clear_clipboard, shared_read_payload_snapshot,
    shared_write_clipboard_payload, start_wayland_polling_clipboard_watcher,
};

/// Isolated Linux Wayland data-control clipboard backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxWaylandClipboardBackend;

impl LinuxWaylandClipboardBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl ClipboardBackend for LinuxWaylandClipboardBackend {
    fn sequence_number(&self) -> Option<u64> {
        None
    }

    fn has_confidential_marker(&self) -> bool {
        false
    }

    fn native_png_format_name(&self) -> &'static str {
        "image/png"
    }

    fn check_native_png_format_before_read(&self) -> bool {
        false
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
        start_wayland_polling_clipboard_watcher(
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
    use cbx_model::AppConfig;
    use cbx_plat_clipboard::{
        LINUX_CONFIDENTIAL_TARGET_NAMES, WaylandImagePollThrottle, should_resync_wayland_baseline,
    };

    use super::*;

    #[test]
    fn wayland_clipboard_contract_throttle_and_baseline_resync_match_spec() {
        let backend = LinuxWaylandClipboardBackend::new();
        assert_eq!(backend.sequence_number(), None);
        assert!(!backend.has_confidential_marker());
        assert_eq!(backend.native_png_format_name(), "image/png");
        assert!(!backend.check_native_png_format_before_read());
        assert!(!backend.prefer_windows_multi_format_png_write());

        let mut throttle = WaylandImagePollThrottle::default();
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert!(throttle.should_probe_image_now());
        throttle.record_image_unchanged();
        assert!(!throttle.should_probe_image_now());

        let gate = CaptureGate::from_config(&AppConfig::default());
        let epoch_before = gate.resume_baseline_epoch();
        gate.pause_indefinitely();
        gate.resume();
        let epoch_after = gate.resume_baseline_epoch();
        assert!(should_resync_wayland_baseline(
            false,
            epoch_before,
            epoch_after
        ));

        let secret_formats = vec![
            "text/plain;charset=utf-8".to_owned(),
            LINUX_CONFIDENTIAL_TARGET_NAMES[0].to_owned(),
        ];
        assert!(gate.should_skip_capture_with_os_marker(
            None,
            None,
            None,
            &secret_formats,
            backend.has_confidential_marker(),
        ));
    }
}
