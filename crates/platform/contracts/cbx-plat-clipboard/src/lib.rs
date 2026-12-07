#![forbid(unsafe_code)]

//! Pure-safe platform contract for OS clipboard reading, writing, self-write loop suppression,
//! confidential/private-window capture gating, corruption self-healing, image bomb guards,
//! and credential autofill restoration.

pub mod autofill;
pub mod corruption;
pub mod gate;
pub mod html_codec;
pub mod image_io;
pub mod privacy_markers;

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cbx_model::{
    ActiveWindowInfo, CapturedClipboardEvent, ClipboardEventHandler, ClipboardPayload,
    PlatformError,
};
use clipboard_rs::common::RustImage;
use clipboard_rs::{
    Clipboard, ClipboardContext, ClipboardHandler, ClipboardWatcher, ClipboardWatcherContext,
    ContentFormat, RustImageData, WatcherShutdown,
};
use image::ImageFormat;

pub use autofill::{
    AutofillAction, AutofillTargetDriver, ClipboardRestoreGuard, execute_account_autofill,
    execute_secret_autofill,
};
pub use corruption::{
    AtomicClipboardTextSnapshot, AtomicTextResolution, AtomicTextSnapshotResult,
    WindowsPlainTextCorruption, detect_corrupted_windows_plain_text, resolve_atomic_text_snapshot,
};
pub use gate::{CaptureGate, SelfWriteInProgressGuard, SelfWriteSuppressor};
pub use html_codec::{
    MAX_CLIP_TEXT_BYTES, extract_visible_text_from_html, has_substantive_html, has_substantive_rtf,
    normalize_html_for_clipboard_write, prefer_rich_text_over_image,
};
pub use image_io::{
    ClipboardReadOutcome, MAX_IMAGE_DECODE_DIMENSION, MAX_IMAGE_DECODE_PIXELS, PNG_MAGIC_HEADER,
    WaylandImagePollThrottle, collect_wayland_probe_mimes, compute_wayland_formats_hash,
    compute_wayland_probe_fingerprint, dimensions_within_decode_budget, is_file_manager_app,
    is_supported_image_file_path, load_image_file_as_png_bytes, load_image_file_as_png_with_dims,
    payload_hash, read_png_ihdr_dimensions, resolve_clipboard_image_payload,
    resolve_clipboard_text_or_image_payload, secondary_payload_fingerprint,
    should_promote_image_file_to_image, should_resync_wayland_baseline,
    single_image_file_path_from_payload,
};
pub use privacy_markers::{
    LINUX_CONFIDENTIAL_TARGET_NAMES, MACOS_CONFIDENTIAL_PASTEBOARD_TYPES,
    WIN_FORMAT_CAN_INCLUDE_IN_HISTORY, WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
    WIN_FORMAT_CLIPBOARD_VIEWER_IGNORE, WIN_FORMAT_EXCLUDE_MONITOR,
    WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS,
    WindowsPrivacyRuleKind, clipboard_read_backoff_ms_for_app, has_delay_saving_format,
    is_heavy_deferred_design_format, is_linux_confidential_target_name,
    is_macos_confidential_pasteboard_type, is_private_browser_window_title,
    is_windows_confidential_format_value, is_windows_dword_flag_confidential_format,
    is_windows_presence_confidential_format, windows_privacy_rule_kind,
};

const CLIPBOARD_LOCK_MAX_ATTEMPTS: usize = 6;
const CLIPBOARD_LOCK_RETRY_DELAY: Duration = Duration::from_millis(15);
const SEQUENCE_SUPPRESS_TTL: Duration = Duration::from_secs(5);
const FALLBACK_FINGERPRINT_TTL: Duration = Duration::from_millis(900);
const DELAY_SAVING_BACKOFF_MS: u64 = 100;

/// Callback injected by the platform bundle to inspect the currently focused desktop window
/// during clipboard capture without introducing lateral contract dependencies.
pub type ForegroundWindowProbe = Arc<dyn Fn() -> ActiveWindowInfo + Send + Sync>;

/// Lifetime handle that terminates an active background clipboard watcher when stopped or dropped.
pub trait ClipboardWatchSubscription: Send {
    fn stop(&mut self);
}

/// Platform backend contract for OS clipboard probing, reading, writing, and change monitoring.
pub trait ClipboardBackend: Send + Sync {
    /// Queries the live OS clipboard sequence/change counter, when supported by the OS.
    fn sequence_number(&self) -> Option<u64>;

    /// Returns `true` when OS-native clipboard metadata marks the current contents confidential.
    fn has_confidential_marker(&self) -> bool;

    /// Returns `true` when Microsoft Word advertises deferred link-object promises whose image
    /// materialization would deadlock the source app.
    fn has_deferred_word_link_object(&self) -> bool {
        false
    }

    /// Attempts an atomic single-lock text/HTML/RTF/locale clipboard snapshot when supported.
    fn read_atomic_text_snapshot(&self, _max_bytes: usize) -> AtomicTextSnapshotResult {
        AtomicTextSnapshotResult::Unsupported
    }

    /// Native clipboard format identifier carrying raw PNG bytes (`"PNG"`, `"public.png"`, `"image/png"`).
    fn native_png_format_name(&self) -> &'static str;

    /// Whether `has(ContentFormat::Other(native_png_format_name()))` should be checked prior to `get_buffer`.
    fn check_native_png_format_before_read(&self) -> bool {
        true
    }

    /// Whether PNG writes should simultaneously populate raw `"PNG"` + DIB with fallback.
    fn prefer_windows_multi_format_png_write(&self) -> bool {
        false
    }

    /// Reads a point-in-time snapshot of the current OS clipboard contents.
    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError>;

    /// Writes `payload` to the OS clipboard while recording exact self-write suppression tokens.
    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        suppressor: &SelfWriteSuppressor,
    ) -> Result<(), PlatformError>;

    /// Clears the OS clipboard while recording exact self-write suppression tokens.
    fn clear(&self, suppressor: &SelfWriteSuppressor) -> Result<(), PlatformError>;

    /// Starts monitoring OS clipboard changes and invokes `on_event` for non-confidential captures.
    fn start_watcher(
        &self,
        gate: CaptureGate,
        suppressor: SelfWriteSuppressor,
        foreground_probe: ForegroundWindowProbe,
        on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError>;
}

/// Pure-safe retry wrapper for contended OS clipboard locks.
pub fn retry_clipboard_op<T, E, F>(mut op: F) -> Result<T, E>
where
    F: FnMut() -> Result<T, E>,
{
    retry_clipboard_op_with(
        CLIPBOARD_LOCK_MAX_ATTEMPTS,
        CLIPBOARD_LOCK_RETRY_DELAY,
        &mut op,
        thread::sleep,
    )
}

pub fn retry_clipboard_op_with<T, E, F, S>(
    max_attempts: usize,
    delay: Duration,
    mut op: F,
    mut sleep_fn: S,
) -> Result<T, E>
where
    F: FnMut() -> Result<T, E>,
    S: FnMut(Duration),
{
    let attempts = max_attempts.max(1);
    let mut attempt = 0;
    loop {
        match op() {
            Ok(val) => return Ok(val),
            Err(err) => {
                attempt += 1;
                if attempt >= attempts {
                    return Err(err);
                }
                sleep_fn(delay);
            }
        }
    }
}

pub const fn next_watcher_backoff_ms(attempt: u32) -> u64 {
    match attempt {
        0 => 250,
        1 => 500,
        2 => 1_000,
        _ => 2_000,
    }
}

pub fn clipboard_backoff_ms_for_window(app_name: Option<&str>, app_id: Option<&str>) -> u64 {
    let from_name = app_name.map(clipboard_read_backoff_ms_for_app).unwrap_or(0);
    let from_id = app_id.map(clipboard_read_backoff_ms_for_app).unwrap_or(0);
    from_name.max(from_id)
}

pub const fn is_clipboard_sequence_superseded(
    entry_seq: Option<u64>,
    current_seq: Option<u64>,
) -> bool {
    match (entry_seq, current_seq) {
        (Some(before), Some(after)) => after != before,
        _ => false,
    }
}

pub fn should_skip_deferred_image_read(
    deferred_word_link_object: bool,
    formats: &[String],
) -> bool {
    deferred_word_link_object
        || formats
            .iter()
            .any(|fmt| is_heavy_deferred_design_format(fmt))
}

pub fn sleep_interruptible(stop_flag: &AtomicBool, total_ms: u64) -> bool {
    const SLICE_MS: u64 = 50;
    let mut slept = 0u64;
    while slept < total_ms {
        if stop_flag.load(Ordering::Acquire) {
            return false;
        }
        let step = (total_ms - slept).min(SLICE_MS);
        thread::sleep(Duration::from_millis(step));
        slept += step;
    }
    !stop_flag.load(Ordering::Acquire)
}

fn read_native_png_bytes(
    backend: &dyn ClipboardBackend,
    ctx: &ClipboardContext,
) -> Option<Vec<u8>> {
    let fmt = backend.native_png_format_name();
    let has_fmt = if backend.check_native_png_format_before_read() {
        ctx.has(ContentFormat::Other(fmt.to_owned()))
    } else {
        true
    };
    if has_fmt {
        ctx.get_buffer(fmt).ok()
    } else {
        None
    }
}

fn write_windows_png_with_fallback<E, MultiFn, FallbackFn>(
    mut write_multi: MultiFn,
    mut write_fallback: FallbackFn,
) -> Result<bool, E>
where
    MultiFn: FnMut() -> Result<(), E>,
    FallbackFn: FnMut() -> Result<(), E>,
{
    match write_multi() {
        Ok(()) => Ok(true),
        Err(_) => {
            write_fallback()?;
            Ok(false)
        }
    }
}

fn write_image_png_to_clipboard(
    backend: &dyn ClipboardBackend,
    ctx: &ClipboardContext,
    png_bytes: &[u8],
) -> Result<(), PlatformError> {
    if backend.prefer_windows_multi_format_png_write() {
        let img = RustImageData::from_bytes(png_bytes)
            .map_err(|err| PlatformError::Clipboard(format!("decode png failed: {err}")))?;
        let mut multi_contents = Some(vec![
            clipboard_rs::ClipboardContent::Other("PNG".to_owned(), png_bytes.to_vec()),
            clipboard_rs::ClipboardContent::Image(img),
        ]);
        write_windows_png_with_fallback(
            || {
                let contents = multi_contents
                    .take()
                    .ok_or_else(|| PlatformError::Clipboard("missing image payload".to_owned()))?;
                ctx.set(contents)
                    .map_err(|err| PlatformError::Clipboard(format!("set png+dib failed: {err}")))
            },
            || {
                let fallback_img = RustImageData::from_bytes(png_bytes)
                    .map_err(|err| PlatformError::Clipboard(format!("decode png failed: {err}")))?;
                ctx.set_image(fallback_img)
                    .map_err(|err| PlatformError::Clipboard(format!("set image failed: {err}")))
            },
        )?;
        Ok(())
    } else {
        let img = RustImageData::from_bytes(png_bytes)
            .map_err(|err| PlatformError::Clipboard(format!("decode png failed: {err}")))?;
        ctx.set_image(img)
            .map_err(|err| PlatformError::Clipboard(format!("set image failed: {err}")))
    }
}

fn read_clipboard_image_payload(
    backend: &dyn ClipboardBackend,
    ctx: &ClipboardContext,
) -> Option<(ClipboardPayload, String)> {
    if !ctx.has(ContentFormat::Image) {
        return None;
    }

    let native_png = read_native_png_bytes(backend, ctx);

    resolve_clipboard_image_payload(native_png, || {
        let img = ctx.get_image().ok()?;
        if img.is_empty() {
            return None;
        }
        let dyn_img = img.get_dynamic_image().ok()?;
        let width = dyn_img.width();
        let height = dyn_img.height();
        if !dimensions_within_decode_budget(width, height) {
            tracing::warn!(
                width,
                height,
                "skipping oversized clipboard image payload to prevent OOM"
            );
            return None;
        }
        let mut cursor = Cursor::new(Vec::new());
        dyn_img.write_to(&mut cursor, ImageFormat::Png).ok()?;
        let png_bytes = cursor.into_inner();
        let payload = ClipboardPayload::Image {
            png_bytes,
            width,
            height,
        };
        let hash = payload_hash(&payload);
        Some((payload, hash))
    })
}

/// Shared classification pipeline reading text, rich-text, image, or file payloads from `ctx`.
pub fn read_clipboard_payload_outcome(
    backend: &dyn ClipboardBackend,
    ctx: &ClipboardContext,
    source_app_name: Option<&str>,
    source_app_id: Option<&str>,
    formats: &[String],
) -> ClipboardReadOutcome {
    let skip_deferred_image =
        should_skip_deferred_image_read(backend.has_deferred_word_link_object(), formats);

    if ctx.has(ContentFormat::Files)
        && let Ok(files) = ctx.get_files()
        && !files.is_empty()
    {
        if files.len() == 1
            && let Some(img_path) = image_io::normalize_local_file_path(&files[0])
            && should_promote_image_file_to_image(source_app_name, source_app_id, &img_path)
        {
            if let Some((png_bytes, width, height)) = load_image_file_as_png_with_dims(&img_path) {
                let payload = ClipboardPayload::Image {
                    png_bytes,
                    width,
                    height,
                };
                let hash = payload_hash(&payload);
                return ClipboardReadOutcome::Captured(payload, hash);
            }
            if !skip_deferred_image
                && let Some((payload, hash)) = read_clipboard_image_payload(backend, ctx)
            {
                return ClipboardReadOutcome::Captured(payload, hash);
            }
        }
        if is_file_manager_app(source_app_name, source_app_id) {
            return ClipboardReadOutcome::Skipped;
        }
        let payload = ClipboardPayload::Files { paths: files };
        let hash = payload_hash(&payload);
        return ClipboardReadOutcome::Captured(payload, hash);
    }

    let (plain, html, rtf) = match backend.read_atomic_text_snapshot(MAX_CLIP_TEXT_BYTES) {
        AtomicTextSnapshotResult::Snapshot(snapshot) => {
            match resolve_atomic_text_snapshot(
                snapshot,
                || match backend.read_atomic_text_snapshot(MAX_CLIP_TEXT_BYTES) {
                    AtomicTextSnapshotResult::Snapshot(next) => Some(next),
                    AtomicTextSnapshotResult::RetryableFailure
                    | AtomicTextSnapshotResult::Unsupported => None,
                },
                thread::sleep,
            ) {
                AtomicTextResolution::Ready { plain, html, rtf } => (plain, html, rtf),
                AtomicTextResolution::SkipCorrupted => return ClipboardReadOutcome::Skipped,
            }
        }
        AtomicTextSnapshotResult::RetryableFailure => {
            return ClipboardReadOutcome::TransientFailure;
        }
        AtomicTextSnapshotResult::Unsupported => {
            let raw_plain = if ctx.has(ContentFormat::Text) {
                ctx.get_text().ok()
            } else {
                None
            };
            let raw_html = if ctx.has(ContentFormat::Html) {
                ctx.get_html().ok().filter(|s| !s.is_empty())
            } else {
                None
            };
            let raw_rtf = if ctx.has(ContentFormat::Rtf) {
                ctx.get_rich_text().ok().filter(|s| !s.is_empty())
            } else {
                None
            };
            if let Some(plain_str) = raw_plain.as_deref()
                && let Some(WindowsPlainTextCorruption::CfHtmlHeaderMisreadAsUtf16 {
                    recovered_html,
                }) =
                    detect_corrupted_windows_plain_text(plain_str, None, raw_html.as_deref(), None)
            {
                let effective_html = raw_html.or(Some(recovered_html));
                if let Some(recovered_plain) = effective_html
                    .as_deref()
                    .and_then(extract_visible_text_from_html)
                {
                    tracing::warn!(
                        reason = "cf_html_utf16_misread_fallback",
                        "recovered corrupted clipboard plain text from CF_HTML header"
                    );
                    (Some(recovered_plain), effective_html, raw_rtf)
                } else {
                    tracing::warn!(
                        reason = "cf_html_utf16_misread_fallback_unrecoverable",
                        "skipping corrupted clipboard text whose payload is a CF_HTML header"
                    );
                    return ClipboardReadOutcome::Skipped;
                }
            } else {
                (raw_plain, raw_html, raw_rtf)
            }
        }
    };
    let has_image = ctx.has(ContentFormat::Image);

    resolve_clipboard_text_or_image_payload(
        plain,
        html,
        rtf,
        has_image,
        skip_deferred_image,
        MAX_CLIP_TEXT_BYTES,
        || read_clipboard_image_payload(backend, ctx),
    )
}

/// Shared point-in-time snapshot reader usable by OS clipboard micro-crates.
pub fn shared_read_payload_snapshot(
    backend: &dyn ClipboardBackend,
) -> Result<Option<ClipboardPayload>, PlatformError> {
    retry_clipboard_op(|| {
        let ctx = ClipboardContext::new()
            .map_err(|err| PlatformError::Clipboard(format!("open clipboard failed: {err}")))?;
        let formats = ctx.available_formats().unwrap_or_default();
        match read_clipboard_payload_outcome(backend, &ctx, None, None, &formats) {
            ClipboardReadOutcome::Captured(payload, _) => Ok(Some(payload)),
            ClipboardReadOutcome::Skipped
            | ClipboardReadOutcome::Empty
            | ClipboardReadOutcome::TransientFailure => Ok(None),
        }
    })
}

/// Shared OS clipboard clear helper with sequence suppression.
pub fn shared_clear_clipboard(
    backend: &dyn ClipboardBackend,
    suppressor: &SelfWriteSuppressor,
) -> Result<(), PlatformError> {
    let pre_seq = backend.sequence_number();
    let _write_guard = pre_seq.map(|_| suppressor.begin_write());
    let result = retry_clipboard_op(|| {
        let ctx = ClipboardContext::new()
            .map_err(|err| PlatformError::Clipboard(format!("open clipboard failed: {err}")))?;
        ctx.clear()
            .map_err(|err| PlatformError::Clipboard(format!("clear clipboard failed: {err}")))
    });
    if result.is_ok() && pre_seq.is_some() {
        let post_seq = backend.sequence_number();
        suppressor.suppress_sequence_range(pre_seq, post_seq, SEQUENCE_SUPPRESS_TTL);
    }
    result
}

/// Shared OS clipboard writer with sequence-range and content-fingerprint self-write suppression.
pub fn shared_write_clipboard_payload(
    backend: &dyn ClipboardBackend,
    payload: &ClipboardPayload,
    suppressor: &SelfWriteSuppressor,
) -> Result<(), PlatformError> {
    let pre_seq = backend.sequence_number();
    let _write_guard = pre_seq.map(|_| suppressor.begin_write());

    let fallback_fingerprints = if pre_seq.is_none() {
        let primary = payload_hash(payload);
        let secondary = secondary_payload_fingerprint(payload);
        suppressor.suppress_for(primary.clone(), FALLBACK_FINGERPRINT_TTL);
        if let Some(ref sec) = secondary {
            suppressor.suppress_for(sec.clone(), FALLBACK_FINGERPRINT_TTL);
        }
        Some((primary, secondary))
    } else {
        None
    };

    let result = retry_clipboard_op(|| {
        let ctx = ClipboardContext::new()
            .map_err(|err| PlatformError::Clipboard(format!("open clipboard failed: {err}")))?;

        match payload {
            ClipboardPayload::Text { plain } => ctx
                .set_text(plain.clone())
                .map_err(|err| PlatformError::Clipboard(format!("set text failed: {err}")))?,
            ClipboardPayload::RichText { plain, html, rtf } => {
                let mut contents = vec![clipboard_rs::ClipboardContent::Text(plain.clone())];
                if let Some(h) = html {
                    let normalized = normalize_html_for_clipboard_write(h);
                    if !normalized.is_empty() {
                        contents.push(clipboard_rs::ClipboardContent::Html(normalized));
                    }
                }
                if let Some(r) = rtf {
                    contents.push(clipboard_rs::ClipboardContent::Rtf(r.clone()));
                }
                ctx.set(contents).map_err(|err| {
                    PlatformError::Clipboard(format!("set rich text failed: {err}"))
                })?;
            }
            ClipboardPayload::Image { png_bytes, .. } => {
                write_image_png_to_clipboard(backend, &ctx, png_bytes)?;
            }
            ClipboardPayload::Files { paths } => {
                ctx.set_files(paths.clone())
                    .map_err(|err| PlatformError::Clipboard(format!("set files failed: {err}")))?;
            }
        }

        Ok(())
    });

    if result.is_ok() {
        if pre_seq.is_some() {
            let post_seq = backend.sequence_number();
            suppressor.suppress_sequence_range(pre_seq, post_seq, SEQUENCE_SUPPRESS_TTL);
        } else if let Some((primary, secondary)) = fallback_fingerprints {
            suppressor.suppress_for(primary, FALLBACK_FINGERPRINT_TTL);
            if let Some(sec) = secondary {
                suppressor.suppress_for(sec, FALLBACK_FINGERPRINT_TTL);
            }
        }
    }
    result
}

#[derive(Clone)]
struct SharedWatcherHandler {
    backend: Arc<dyn ClipboardBackend>,
    gate: CaptureGate,
    suppressor: SelfWriteSuppressor,
    foreground_probe: ForegroundWindowProbe,
    on_event: Arc<ClipboardEventHandler>,
}

impl SharedWatcherHandler {
    fn handle_change(&self) {
        if self.gate.is_paused() {
            return;
        }

        let entry_seq = self.backend.sequence_number();
        if self.suppressor.should_ignore_sequence(entry_seq) {
            return;
        }

        if self.gate.take_ignore_next_once() {
            if let Some(seq) = entry_seq {
                self.suppressor
                    .suppress_sequence(seq, SEQUENCE_SUPPRESS_TTL);
            }
            return;
        }

        let win_info = (self.foreground_probe)();
        let app_backoff_ms = clipboard_backoff_ms_for_window(
            win_info.app_name.as_deref(),
            win_info.app_id.as_deref(),
        );
        if app_backoff_ms > 0 {
            thread::sleep(Duration::from_millis(app_backoff_ms));
            let after_seq = self.backend.sequence_number();
            if is_clipboard_sequence_superseded(entry_seq, after_seq)
                || self.suppressor.should_ignore_sequence(after_seq)
            {
                return;
            }
        }

        let mut delay_saving_backed_off = app_backoff_ms > 0;
        let captured = retry_clipboard_op(|| {
            if self.gate.is_paused() {
                return Ok(None);
            }
            let ctx = ClipboardContext::new().map_err(|err| err.to_string())?;
            let formats = ctx.available_formats().unwrap_or_default();
            if !delay_saving_backed_off && has_delay_saving_format(&formats) {
                delay_saving_backed_off = true;
                drop(ctx);
                thread::sleep(Duration::from_millis(DELAY_SAVING_BACKOFF_MS));
                let after_seq = self.backend.sequence_number();
                if is_clipboard_sequence_superseded(entry_seq, after_seq)
                    || self.suppressor.should_ignore_sequence(after_seq)
                {
                    return Ok(None);
                }
                return Err("delay-saving clipboard format backoff".to_owned());
            }
            let os_confidential =
                self.gate.ignores_confidential() && self.backend.has_confidential_marker();
            if self.gate.should_skip_capture_with_os_marker(
                win_info.app_name.as_deref(),
                win_info.app_id.as_deref(),
                win_info.window_title.as_deref(),
                &formats,
                os_confidential,
            ) {
                return Ok(None);
            }
            match read_clipboard_payload_outcome(
                self.backend.as_ref(),
                &ctx,
                win_info.app_name.as_deref(),
                win_info.app_id.as_deref(),
                &formats,
            ) {
                ClipboardReadOutcome::Captured(payload, hash) => Ok(Some((payload, hash))),
                ClipboardReadOutcome::Skipped => Ok(None),
                ClipboardReadOutcome::TransientFailure => {
                    Err("transient atomic clipboard snapshot lock or sequence drift".to_owned())
                }
                ClipboardReadOutcome::Empty => {
                    if !formats.is_empty() {
                        Err("transient empty clipboard read while formats advertised".to_owned())
                    } else {
                        Ok(None)
                    }
                }
            }
        });

        let Ok(Some((payload, hash))) = captured else {
            return;
        };

        if self.gate.is_paused()
            || self
                .suppressor
                .should_ignore_sequence(self.backend.sequence_number())
        {
            return;
        }
        let secondary_fp = secondary_payload_fingerprint(&payload);
        let ignored = match secondary_fp.as_deref() {
            Some(sec) => self.suppressor.should_ignore_any(&[hash.as_str(), sec]),
            None => self.suppressor.should_ignore(&hash),
        };
        if ignored {
            return;
        }

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        (self.on_event)(CapturedClipboardEvent {
            payload,
            source_app_name: win_info.app_name,
            source_app_id: win_info.app_id,
            captured_at_ms: now_ms,
        });
    }
}

impl ClipboardHandler for SharedWatcherHandler {
    fn on_clipboard_change(&mut self) {
        self.handle_change();
    }
}

struct NativeWatcherSubscription {
    stop_flag: Arc<AtomicBool>,
    shutdown_slot: Arc<Mutex<Option<WatcherShutdown>>>,
}

impl ClipboardWatchSubscription for NativeWatcherSubscription {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Ok(mut slot) = self.shutdown_slot.lock()
            && let Some(shutdown) = slot.take()
        {
            shutdown.stop();
        }
    }
}

impl Drop for NativeWatcherSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts a recoverable event-driven OS clipboard watcher thread for Windows, macOS, or Linux X11.
pub fn start_standard_clipboard_watcher(
    backend: Arc<dyn ClipboardBackend>,
    gate: CaptureGate,
    suppressor: SelfWriteSuppressor,
    foreground_probe: ForegroundWindowProbe,
    on_event: ClipboardEventHandler,
) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
    let handler = SharedWatcherHandler {
        backend,
        gate,
        suppressor,
        foreground_probe,
        on_event: Arc::new(on_event),
    };

    let mut initial_watcher = ClipboardWatcherContext::new()
        .map_err(|err| PlatformError::Clipboard(format!("init clipboard watcher failed: {err}")))?;
    let initial_shutdown = initial_watcher.get_shutdown_channel();
    initial_watcher.add_handler(handler.clone());

    let stop_flag = Arc::new(AtomicBool::new(false));
    let shutdown_slot = Arc::new(Mutex::new(Some(initial_shutdown)));
    let worker_stop = Arc::clone(&stop_flag);
    let worker_shutdown = Arc::clone(&shutdown_slot);

    thread::Builder::new()
        .name("clipboardx-watcher".to_owned())
        .spawn(move || {
            let mut next_watcher = Some(initial_watcher);
            let mut restart_attempt: u32 = 0;

            while !worker_stop.load(Ordering::Acquire) {
                let mut watcher = match next_watcher.take() {
                    Some(w) => w,
                    None => match ClipboardWatcherContext::new() {
                        Ok(mut w) => {
                            let shutdown = w.get_shutdown_channel();
                            w.add_handler(handler.clone());
                            if let Ok(mut slot) = worker_shutdown.lock() {
                                *slot = Some(shutdown);
                            }
                            if worker_stop.load(Ordering::Acquire) {
                                if let Ok(mut slot) = worker_shutdown.lock()
                                    && let Some(s) = slot.take()
                                {
                                    s.stop();
                                }
                                break;
                            }
                            w
                        }
                        Err(err) => {
                            tracing::warn!(
                                attempt = restart_attempt,
                                error = %err,
                                "failed to reinitialize clipboard watcher; retrying"
                            );
                            let delay = next_watcher_backoff_ms(restart_attempt);
                            restart_attempt = restart_attempt.saturating_add(1);
                            if !sleep_interruptible(&worker_stop, delay) {
                                break;
                            }
                            continue;
                        }
                    },
                };

                let started_at = Instant::now();
                watcher.start_watch();

                if worker_stop.load(Ordering::Acquire) {
                    break;
                }

                if started_at.elapsed() >= Duration::from_secs(10) {
                    restart_attempt = 0;
                }
                let delay = next_watcher_backoff_ms(restart_attempt);
                restart_attempt = restart_attempt.saturating_add(1);
                tracing::warn!(
                    retry_delay_ms = delay,
                    "clipboard watcher exited unexpectedly; restarting"
                );
                if !sleep_interruptible(&worker_stop, delay) {
                    break;
                }
            }
        })
        .map_err(|err| PlatformError::Clipboard(format!("spawn watcher thread failed: {err}")))?;

    Ok(Box::new(NativeWatcherSubscription {
        stop_flag,
        shutdown_slot,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WaylandProbeSnapshot {
    formats_hash: [u8; 32],
    light_fingerprint: Option<[u8; 32]>,
    image_fingerprint: Option<[u8; 32]>,
}

struct WaylandPollingSubscription {
    stop_flag: Arc<AtomicBool>,
}

impl ClipboardWatchSubscription for WaylandPollingSubscription {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
    }
}

impl Drop for WaylandPollingSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

fn probe_wayland_snapshot(
    ctx: &ClipboardContext,
    previous: Option<&WaylandProbeSnapshot>,
    throttle: &mut WaylandImagePollThrottle,
) -> Option<WaylandProbeSnapshot> {
    let formats = ctx.available_formats().ok()?;
    let formats_hash = compute_wayland_formats_hash(&formats)?;
    let probe_mimes = collect_wayland_probe_mimes(&formats);

    let mut light_buffers: Vec<(&'static str, Vec<u8>)> = Vec::with_capacity(probe_mimes.len());
    let mut has_image_png = false;

    for mime in probe_mimes {
        if mime == "image/png" {
            has_image_png = true;
            continue;
        }
        let bytes = if mime == "text/plain" {
            ctx.get_text().ok().map(String::into_bytes)
        } else {
            ctx.get_buffer(mime).ok()
        };
        if let Some(data) = bytes {
            light_buffers.push((mime, data));
        }
    }

    let borrowed_light: Vec<(&str, &[u8])> = light_buffers
        .iter()
        .map(|(mime, data)| (*mime, data.as_slice()))
        .collect();
    let light_fingerprint = if borrowed_light.is_empty() {
        None
    } else {
        compute_wayland_probe_fingerprint(&formats, &borrowed_light)
    };

    let same_formats_and_light = previous.is_some_and(|prev| {
        prev.formats_hash == formats_hash && prev.light_fingerprint == light_fingerprint
    });

    let image_fingerprint = if !has_image_png {
        None
    } else if !same_formats_and_light {
        throttle.reset();
        ctx.get_buffer("image/png").ok().and_then(|raw| {
            compute_wayland_probe_fingerprint(&formats, &[("image/png", raw.as_slice())])
        })
    } else if !light_buffers.is_empty() {
        previous.and_then(|prev| prev.image_fingerprint)
    } else if throttle.should_probe_image_now() {
        let next_img_fp = ctx.get_buffer("image/png").ok().and_then(|raw| {
            compute_wayland_probe_fingerprint(&formats, &[("image/png", raw.as_slice())])
        });
        if previous.is_some_and(|prev| prev.image_fingerprint == next_img_fp) {
            throttle.record_image_unchanged();
        } else {
            throttle.reset();
        }
        next_img_fp
    } else {
        previous.and_then(|prev| prev.image_fingerprint)
    };

    Some(WaylandProbeSnapshot {
        formats_hash,
        light_fingerprint,
        image_fingerprint,
    })
}

/// Starts the adaptive Wayland data-control polling watcher with fallback to standard watcher.
pub fn start_wayland_polling_clipboard_watcher(
    backend: Arc<dyn ClipboardBackend>,
    gate: CaptureGate,
    suppressor: SelfWriteSuppressor,
    foreground_probe: ForegroundWindowProbe,
    on_event: ClipboardEventHandler,
) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
    let Ok(initial_ctx) = ClipboardContext::new() else {
        return start_standard_clipboard_watcher(
            backend,
            gate,
            suppressor,
            foreground_probe,
            on_event,
        );
    };

    let handler = SharedWatcherHandler {
        backend,
        gate,
        suppressor,
        foreground_probe,
        on_event: Arc::new(on_event),
    };
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop_flag);

    thread::Builder::new()
        .name("clipboardx-wayland-watcher".to_owned())
        .spawn(move || {
            const POLL_INTERVAL_MS: u64 = 350;

            let mut throttle = WaylandImagePollThrottle::default();
            let mut was_paused = handler.gate.is_paused();
            let mut seen_resume_epoch = handler.gate.resume_baseline_epoch();
            let mut last_snapshot = if was_paused {
                None
            } else {
                probe_wayland_snapshot(&initial_ctx, None, &mut throttle)
            };
            drop(initial_ctx);

            while !stop_worker.load(Ordering::Acquire) {
                if !sleep_interruptible(&stop_worker, POLL_INTERVAL_MS) {
                    return;
                }
                if handler.gate.is_paused() {
                    was_paused = true;
                    continue;
                }
                let current_epoch = handler.gate.resume_baseline_epoch();
                let Ok(ctx) = ClipboardContext::new() else {
                    continue;
                };
                if should_resync_wayland_baseline(was_paused, seen_resume_epoch, current_epoch) {
                    throttle.reset();
                    last_snapshot = probe_wayland_snapshot(&ctx, None, &mut throttle);
                    was_paused = false;
                    seen_resume_epoch = current_epoch;
                    continue;
                }

                let next_snapshot =
                    probe_wayland_snapshot(&ctx, last_snapshot.as_ref(), &mut throttle);
                if next_snapshot != last_snapshot {
                    let has_content = next_snapshot.is_some();
                    last_snapshot = next_snapshot;
                    throttle.reset();
                    if has_content {
                        handler.handle_change();
                    }
                }
            }
        })
        .map_err(|err| {
            PlatformError::Clipboard(format!("spawn wayland watcher thread failed: {err}"))
        })?;

    Ok(Box::new(WaylandPollingSubscription { stop_flag }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_backoff_and_deferred_image_helpers_behave_accurately() {
        let mut calls = 0usize;
        let ok = retry_clipboard_op_with(
            CLIPBOARD_LOCK_MAX_ATTEMPTS,
            Duration::ZERO,
            || {
                calls += 1;
                if calls < 3 { Err("busy") } else { Ok("ready") }
            },
            |_| {},
        );
        assert_eq!(ok, Ok("ready"));
        assert_eq!(calls, 3);

        assert_eq!(next_watcher_backoff_ms(0), 250);
        assert_eq!(next_watcher_backoff_ms(1), 500);
        assert_eq!(next_watcher_backoff_ms(2), 1_000);
        assert_eq!(next_watcher_backoff_ms(3), 2_000);

        assert_eq!(clipboard_backoff_ms_for_window(Some("mstsc.exe"), None), 80);
        assert!(is_clipboard_sequence_superseded(Some(10), Some(11)));
        assert!(!is_clipboard_sequence_superseded(Some(10), Some(10)));
        assert!(should_skip_deferred_image_read(
            false,
            &["Adobe Photoshop Image".to_owned()]
        ));

        let mut fallback_called = false;
        assert_eq!(
            write_windows_png_with_fallback::<&str, _, _>(
                || Err("multi failed"),
                || {
                    fallback_called = true;
                    Ok(())
                }
            ),
            Ok(false)
        );
        assert!(fallback_called);
    }
}
