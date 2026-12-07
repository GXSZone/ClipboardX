#![forbid(unsafe_code)]

//! Pure-safe Linux X11 [`ClipboardBackend`] implementation.
//!
//! Uses dual-fingerprint [`SelfWriteSuppressor`] tracking (`sequence_number` returns `None`),
//! relies on [`CaptureGate`] scanning advertised X11 selection targets against
//! [`cbx_plat_clipboard::LINUX_CONFIDENTIAL_TARGET_NAMES`] (`x-kde-passwordManagerHint`,
//! KeePassXC, Bitwarden, CopyQ, and secret MIME hints), reads raw `"image/png"` buffers directly,
//! and runs the recoverable event-driven X11 clipboard watcher.

use std::sync::Arc;

use cbx_model::{ClipboardEventHandler, ClipboardPayload, PlatformError};
use cbx_plat_clipboard::{
    CaptureGate, ClipboardBackend, ClipboardWatchSubscription, ForegroundWindowProbe,
    SelfWriteSuppressor, shared_clear_clipboard, shared_read_payload_snapshot,
    shared_write_clipboard_payload, start_standard_clipboard_watcher,
};

/// Isolated Linux X11 clipboard reading, writing, and event-driven change monitoring backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxX11ClipboardBackend;

impl LinuxX11ClipboardBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl ClipboardBackend for LinuxX11ClipboardBackend {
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
    use cbx_model::AppConfig;
    use cbx_plat_clipboard::LINUX_CONFIDENTIAL_TARGET_NAMES;

    use super::*;

    #[test]
    fn x11_clipboard_contract_properties_and_privacy_mime_filtering_match_spec() {
        let backend = LinuxX11ClipboardBackend::new();
        assert_eq!(backend.sequence_number(), None);
        assert!(!backend.has_confidential_marker());
        assert_eq!(backend.native_png_format_name(), "image/png");
        assert!(!backend.check_native_png_format_before_read());
        assert!(!backend.prefer_windows_multi_format_png_write());

        let gate = CaptureGate::from_config(&AppConfig::default());
        for &mime in LINUX_CONFIDENTIAL_TARGET_NAMES {
            let formats = vec!["UTF8_STRING".to_owned(), mime.to_owned()];
            assert!(
                gate.should_skip_capture_with_os_marker(
                    Some("KeePassXC"),
                    Some("keepassxc"),
                    None,
                    &formats,
                    backend.has_confidential_marker(),
                ),
                "expected confidential X11 target `{mime}` to be blocked by CaptureGate"
            );
        }

        let normal_formats = vec!["UTF8_STRING".to_owned(), "text/plain".to_owned()];
        assert!(!gate.should_skip_capture_with_os_marker(
            Some("Alacritty"),
            Some("alacritty"),
            None,
            &normal_formats,
            backend.has_confidential_marker(),
        ));
    }
}
