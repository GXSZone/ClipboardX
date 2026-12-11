//! macOS AppKit `NSPasteboard` native clipboard backend (`ClipboardBackend`) with zero third-party
//! clipboard crate.
//!
//! Directly reads, writes, clears, and monitors `NSPasteboard.generalPasteboard` (`changeCount`),
//! honoring password-manager concealed/transient UTIs and Microsoft Word deferred link-object
//! promises (`com.microsoft.Link-Source` + `com.microsoft.ObjectLink`).

#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex};
#[cfg(target_os = "macos")]
use std::thread::{self, JoinHandle};

use cbx_model::{ClipboardEventHandler, ClipboardPayload, ClipboardWriteBatch, PlatformError};
use cbx_platform_shared::{
    CaptureGate, ClipboardBackend, ClipboardWatchSubscription, ForegroundWindowProbe,
    SelfWriteSuppressor, is_macos_confidential_pasteboard_type,
};
#[cfg(target_os = "macos")]
use cbx_platform_shared::{
    ClipboardReadOutcome, MAX_CLIP_TEXT_BYTES, NativeChangeProcessor, NativeClipboardProbe,
    RawClipboardData, classify_raw_clipboard_data, execute_suppressed_clear,
    execute_suppressed_write, execute_suppressed_write_batch, sleep_interruptible,
};

#[cfg(target_os = "macos")]
use crate::ffi::appkit;

/// Native macOS pasteboard UTI carrying raw PNG image data.
pub const MACOS_NATIVE_PNG_UTI: &str = "public.png";

/// Microsoft Word pasteboard type advertised for bookmarked or cross-referenced selections.
pub const MICROSOFT_WORD_LINK_SOURCE_TYPE: &str = "com.microsoft.Link-Source";

/// Microsoft Word companion pasteboard type paired with [`MICROSOFT_WORD_LINK_SOURCE_TYPE`] on
/// deferred image/PDF promises whose eager materialization deadlocks Word.
pub const MICROSOFT_WORD_OBJECT_LINK_TYPE: &str = "com.microsoft.ObjectLink";

#[cfg(target_os = "macos")]
const MAX_MACOS_IMAGE_BYTES: usize = 64 * 1024 * 1024;
#[cfg(target_os = "macos")]
const MACOS_CHANGE_POLL_MS: u64 = 180;
#[cfg(target_os = "macos")]
const MACOS_COALESCE_MS: u64 = 50;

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

#[cfg(target_os = "macos")]
fn probe_macos_pasteboard(
    check_confidential: bool,
    collect_native_raw: bool,
    source_app_name: Option<&str>,
    source_app_id: Option<&str>,
) -> NativeClipboardProbe {
    let Some(raw_pb) = appkit::read_pasteboard_raw(
        MAX_CLIP_TEXT_BYTES,
        MAX_MACOS_IMAGE_BYTES,
        collect_native_raw,
    ) else {
        return NativeClipboardProbe::Busy("NSPasteboard unavailable".to_owned());
    };
    let type_refs: Vec<&str> = raw_pb.formats.iter().map(String::as_str).collect();
    let os_confidential = has_any_confidential_pasteboard_type(&type_refs);
    if check_confidential && os_confidential {
        return NativeClipboardProbe::ConfidentialBlocked;
    }
    let deferred_word = has_deferred_word_link_object_types(&type_refs);
    let raw_tiff = raw_pb.raw_tiff;
    let has_image = raw_pb.native_png.is_some() || raw_tiff.is_some();

    let mut raw = RawClipboardData {
        formats: raw_pb.formats.clone(),
        files: raw_pb.files,
        atomic_text: None,
        plain_text: raw_pb.plain_text,
        html: raw_pb.html,
        rtf: raw_pb.rtf,
        has_image,
        native_png: raw_pb.native_png,
        deferred_word_link_object: deferred_word,
        native_formats: raw_pb.native_formats,
    };
    let captured_native_formats = std::mem::take(&mut raw.native_formats);
    let outcome = classify_raw_clipboard_data(
        raw,
        source_app_name,
        source_app_id,
        || None,
        move || {
            raw_tiff
                .as_deref()
                .and_then(|tiff| appkit::convert_tiff_to_png_with_dims(tiff, MAX_MACOS_IMAGE_BYTES))
        },
    );
    let ready_native_formats = if matches!(outcome, ClipboardReadOutcome::Captured(..)) {
        captured_native_formats
    } else {
        Vec::new()
    };

    NativeClipboardProbe::Ready {
        formats: raw_pb.formats,
        native_formats: ready_native_formats,
        os_confidential,
        outcome,
    }
}

#[cfg(target_os = "macos")]
struct MacosWatcherSubscription {
    stop_flag: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

#[cfg(target_os = "macos")]
impl ClipboardWatchSubscription for MacosWatcherSubscription {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Ok(mut slot) = self.worker.lock()
            && let Some(handle) = slot.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for MacosWatcherSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

impl ClipboardBackend for MacosClipboardBackend {
    fn sequence_number(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            appkit::general_pasteboard_change_count()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn has_confidential_marker(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            let owned = appkit::read_general_pasteboard_types();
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
            let owned = appkit::read_general_pasteboard_types();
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
        #[cfg(target_os = "macos")]
        {
            match probe_macos_pasteboard(false, false, None, None) {
                NativeClipboardProbe::Ready {
                    outcome: ClipboardReadOutcome::Captured(payload, _),
                    ..
                } => Ok(Some(payload)),
                NativeClipboardProbe::Ready { .. } | NativeClipboardProbe::ConfidentialBlocked => {
                    Ok(None)
                }
                NativeClipboardProbe::Busy(err) => Err(PlatformError::Clipboard(err)),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported(
                "macOS pasteboard backend is unavailable on non-macOS targets".to_owned(),
            ))
        }
    }

    fn read_batch_snapshot(&self) -> Result<Option<ClipboardWriteBatch>, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            match probe_macos_pasteboard(false, true, None, None) {
                NativeClipboardProbe::Ready {
                    native_formats,
                    outcome: ClipboardReadOutcome::Captured(payload, _),
                    ..
                } => Ok(Some(ClipboardWriteBatch::with_native_formats(
                    payload,
                    native_formats,
                ))),
                NativeClipboardProbe::Ready { .. } | NativeClipboardProbe::ConfidentialBlocked => {
                    Ok(None)
                }
                NativeClipboardProbe::Busy(err) => Err(PlatformError::Clipboard(err)),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported(
                "macOS pasteboard backend is unavailable on non-macOS targets".to_owned(),
            ))
        }
    }

    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        suppressor: &SelfWriteSuppressor,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            execute_suppressed_write(self, payload, suppressor, || {
                appkit::write_pasteboard_payload(payload)
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (payload, suppressor);
            Err(PlatformError::Unsupported(
                "macOS pasteboard backend is unavailable on non-macOS targets".to_owned(),
            ))
        }
    }

    fn write_batch(
        &self,
        batch: &ClipboardWriteBatch,
        suppressor: &SelfWriteSuppressor,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            execute_suppressed_write_batch(self, batch, suppressor, || {
                appkit::write_pasteboard_batch(batch)
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (batch, suppressor);
            Err(PlatformError::Unsupported(
                "macOS pasteboard backend is unavailable on non-macOS targets".to_owned(),
            ))
        }
    }

    fn clear(&self, suppressor: &SelfWriteSuppressor) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            execute_suppressed_clear(self, suppressor, appkit::clear_general_pasteboard)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = suppressor;
            Err(PlatformError::Unsupported(
                "macOS pasteboard backend is unavailable on non-macOS targets".to_owned(),
            ))
        }
    }

    fn start_watcher(
        &self,
        gate: CaptureGate,
        suppressor: SelfWriteSuppressor,
        foreground_probe: ForegroundWindowProbe,
        on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            let processor = NativeChangeProcessor::new(
                Arc::new(*self),
                gate,
                suppressor,
                foreground_probe,
                on_event,
            );
            let stop_flag = Arc::new(AtomicBool::new(false));
            let worker_stop = Arc::clone(&stop_flag);
            let handle = thread::Builder::new()
                .name("cbx-macos-pasteboard-watcher".to_owned())
                .spawn(move || {
                    let mut last_count = appkit::general_pasteboard_change_count();
                    while !worker_stop.load(Ordering::Acquire) {
                        if !sleep_interruptible(&worker_stop, MACOS_CHANGE_POLL_MS) {
                            break;
                        }
                        let current = appkit::general_pasteboard_change_count();
                        if current != last_count {
                            if !sleep_interruptible(&worker_stop, MACOS_COALESCE_MS) {
                                break;
                            }
                            last_count = appkit::general_pasteboard_change_count();
                            if worker_stop.load(Ordering::Acquire) {
                                break;
                            }
                            processor.process_change(
                                MACOS_COALESCE_MS,
                                |check_conf, app_name, app_id| {
                                    probe_macos_pasteboard(check_conf, true, app_name, app_id)
                                },
                            );
                        }
                    }
                })
                .map_err(|err| {
                    PlatformError::Clipboard(format!(
                        "spawn macOS pasteboard watcher failed: {err}"
                    ))
                })?;

            Ok(Box::new(MacosWatcherSubscription {
                stop_flag,
                worker: Mutex::new(Some(handle)),
            }))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (gate, suppressor, foreground_probe, on_event);
            Err(PlatformError::Unsupported(
                "macOS pasteboard watcher is unavailable on non-macOS targets".to_owned(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use cbx_platform_shared::MACOS_CONFIDENTIAL_PASTEBOARD_TYPES;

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
