#![forbid(unsafe_code)]

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clipboard_rs::common::RustImage;
use clipboard_rs::{
    Clipboard, ClipboardContext, ClipboardHandler, ClipboardWatcher, ClipboardWatcherContext,
    ContentFormat, WatcherShutdown,
};
use clipboardx_model::{
    CapturedClipboardEvent, ClipboardEventHandler, ClipboardPayload, PlatformError,
};
use clipboardx_platform_shared::{AtomicTextSnapshotResult, has_delay_saving_format};
use image::ImageFormat;

use crate::privacy::{CaptureGate, SelfWriteSuppressor};

mod codec;
mod driver;
#[cfg(any(target_os = "linux", test))]
mod wayland_poll;

pub use codec::{MAX_CLIP_TEXT_BYTES, normalize_html_for_clipboard_write};

use codec::{
    AtomicTextResolution, ClipboardReadOutcome, MAX_IMAGE_DECODE_DIMENSION,
    WindowsPlainTextCorruption, detect_corrupted_windows_plain_text,
    dimensions_within_decode_budget, extract_visible_text_from_html, hex_nibble, payload_hash,
    read_png_ihdr_dimensions, resolve_atomic_text_snapshot, resolve_clipboard_image_payload,
    resolve_clipboard_text_or_image_payload, secondary_payload_fingerprint,
};
use driver::{
    clipboard_backoff_ms_for_window, is_clipboard_sequence_superseded, read_native_png_bytes,
    should_skip_deferred_image_read, write_image_png_to_clipboard,
};

const CLIPBOARD_LOCK_MAX_ATTEMPTS: usize = 6;
const CLIPBOARD_LOCK_RETRY_DELAY: Duration = Duration::from_millis(15);
const SEQUENCE_SUPPRESS_TTL: Duration = Duration::from_secs(5);
const FALLBACK_FINGERPRINT_TTL: Duration = Duration::from_millis(900);
const DELAY_SAVING_BACKOFF_MS: u64 = 100;

/// Hard byte cap for promoting a local IM cache image file into an encrypted clipboard image.
/// Larger files remain path references (`ClipKind::Files`) to avoid memory spikes.
const MAX_IMAGE_FILE_OCR_BYTES: u64 = 16 * 1024 * 1024;
/// Hard allocator ceiling passed to `image::Limits` (`128 MiB`) as a defense-in-depth OOM guard.
const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum stored edge length when re-encoding non-PNG camera/chat photos (JPG/WebP/BMP/GIF)
/// into PNG so 4K/tall chat photos stay crisp for OCR while shrinking RAM/disk footprint ~75%.
const MAX_REENCODED_IMAGE_EDGE: u32 = 2560;
const IMAGE_FILE_READ_ATTEMPTS: usize = 3;
const IMAGE_FILE_READ_RETRY_DELAY: Duration = Duration::from_millis(35);

const IM_APP_KEYWORDS: &[&str] = &[
    "wechat", "weixin", "wxwork", "wecom", "qq", "qqnt", "tim", "feishu", "lark", "dingtalk",
    "telegram", "discord", "slack", "whatsapp", "line",
];

const IM_CACHE_PATH_HINTS: &[&str] = &[
    "xwechat_files",
    "wechat files",
    "tencent files",
    "wxwork",
    "larkshell",
    "feishu",
    "dingtalk",
    "telegram desktop",
];

const FILE_MANAGER_APP_KEYWORDS: &[&str] = &[
    "explorer",
    "finder",
    "nautilus",
    "dolphin",
    "thunar",
    "nemo",
    "pcmanfm",
    "totalcmd",
    "dopus",
    "q-dir",
    "xyplorer",
    "onecommander",
];

fn retry_clipboard_op<T, E, F>(mut op: F) -> Result<T, E>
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

fn retry_clipboard_op_with<T, E, F, S>(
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

const fn next_watcher_backoff_ms(attempt: u32) -> u64 {
    match attempt {
        0 => 250,
        1 => 500,
        2 => 1_000,
        _ => 2_000,
    }
}

enum WatcherBackend {
    Native {
        stop_flag: Arc<AtomicBool>,
        shutdown_slot: Arc<Mutex<Option<WatcherShutdown>>>,
    },
    #[cfg(target_os = "linux")]
    WaylandPolling(Arc<AtomicBool>),
}

/// Guard handle that stops the background clipboard watcher when dropped.
pub struct ClipboardWatcherHandle {
    backend: Option<WatcherBackend>,
}

impl Drop for ClipboardWatcherHandle {
    fn drop(&mut self) {
        match self.backend.take() {
            Some(WatcherBackend::Native {
                stop_flag,
                shutdown_slot,
            }) => {
                stop_flag.store(true, Ordering::Release);
                if let Ok(mut slot) = shutdown_slot.lock()
                    && let Some(shutdown) = slot.take()
                {
                    shutdown.stop();
                }
            }
            #[cfg(target_os = "linux")]
            Some(WatcherBackend::WaylandPolling(stop_flag)) => {
                stop_flag.store(true, Ordering::Release);
            }
            None => {}
        }
    }
}

/// Synchronizes the clipboard baseline upon resuming from a paused state so items copied while
/// paused are never retroactively ingested into history (`CopyQ #3787`).
pub fn sync_resume_baseline(gate: &CaptureGate, suppressor: &SelfWriteSuppressor) {
    gate.sync_resume_baseline(suppressor);
}

#[derive(Clone)]
pub(super) struct HandlerAdapter {
    pub(super) gate: CaptureGate,
    suppressor: SelfWriteSuppressor,
    on_event: Arc<ClipboardEventHandler>,
}

impl ClipboardHandler for HandlerAdapter {
    fn on_clipboard_change(&mut self) {
        // Fast-path 0: zero clipboard I/O while capture is paused.
        if self.gate.is_paused() {
            return;
        }

        // Fast-path 1: check exact OS clipboard sequence number before opening the clipboard or
        // decoding any large image payload so self-writes cost zero I/O or PNG work.
        let entry_seq = crate::clipboard_sequence_number();
        if self.suppressor.should_ignore_sequence(entry_seq) {
            return;
        }

        // Fast-path 2: honor one-shot "ignore next copy" armed by the user before reading payloads.
        if self.gate.take_ignore_next_once() {
            if let Some(seq) = entry_seq {
                self.suppressor
                    .suppress_sequence(seq, SEQUENCE_SUPPRESS_TTL);
            }
            return;
        }

        let win_info = crate::foreground_window_info();
        let app_backoff_ms = clipboard_backoff_ms_for_window(
            win_info.app_name.as_deref(),
            win_info.app_id.as_deref(),
        );
        if app_backoff_ms > 0 {
            thread::sleep(Duration::from_millis(app_backoff_ms));
            let after_seq = crate::clipboard_sequence_number();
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
                let after_seq = crate::clipboard_sequence_number();
                if is_clipboard_sequence_superseded(entry_seq, after_seq)
                    || self.suppressor.should_ignore_sequence(after_seq)
                {
                    return Ok(None);
                }
                return Err("delay-saving clipboard format backoff".to_owned());
            }
            if self.gate.should_skip_capture_for_window(
                win_info.app_name.as_deref(),
                win_info.app_id.as_deref(),
                win_info.window_title.as_deref(),
                &formats,
            ) {
                return Ok(None);
            }
            match read_clipboard_payload_outcome(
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

        // Re-check pause/sequence after reading in case state changed concurrently, and check
        // content fingerprints for platforms without OS sequence counters (Linux).
        if self.gate.is_paused()
            || self
                .suppressor
                .should_ignore_sequence(crate::clipboard_sequence_number())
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

pub(super) fn sleep_interruptible(stop_flag: &AtomicBool, total_ms: u64) -> bool {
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

/// Starts the background OS clipboard watcher thread with automatic recovery if the OS watcher
/// exits unexpectedly (e.g. RDP switch, Explorer restart, or sleep/resume).
pub fn start_clipboard_watcher(
    gate: CaptureGate,
    suppressor: SelfWriteSuppressor,
    on_event: ClipboardEventHandler,
) -> Result<ClipboardWatcherHandle, PlatformError> {
    let handler = HandlerAdapter {
        gate,
        suppressor,
        on_event: Arc::new(on_event),
    };

    #[cfg(target_os = "linux")]
    if clipboardx_platform_shared::is_wayland_env_from_process()
        && let Ok(initial_ctx) = ClipboardContext::new()
    {
        let stop_flag = wayland_poll::start_wayland_polling_watcher(initial_ctx, handler)?;
        return Ok(ClipboardWatcherHandle {
            backend: Some(WatcherBackend::WaylandPolling(stop_flag)),
        });
    }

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

                let started_at = std::time::Instant::now();
                watcher.start_watch();

                if worker_stop.load(Ordering::Acquire) {
                    break;
                }

                // Reset backoff when the watcher ran stably for at least 10 seconds before exiting.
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

    Ok(ClipboardWatcherHandle {
        backend: Some(WatcherBackend::Native {
            stop_flag,
            shutdown_slot,
        }),
    })
}

pub fn read_payload_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
    retry_clipboard_op(|| {
        let ctx = ClipboardContext::new()
            .map_err(|err| PlatformError::Clipboard(format!("open clipboard failed: {err}")))?;
        Ok(read_clipboard_payload(&ctx, None, None).map(|(payload, _)| payload))
    })
}

pub fn clear_clipboard() -> Result<(), PlatformError> {
    retry_clipboard_op(|| {
        let ctx = ClipboardContext::new()
            .map_err(|err| PlatformError::Clipboard(format!("open clipboard failed: {err}")))?;
        ctx.clear()
            .map_err(|err| PlatformError::Clipboard(format!("clear clipboard failed: {err}")))
    })
}

pub(crate) fn clear_clipboard_with_suppressor(
    suppressor: &SelfWriteSuppressor,
) -> Result<(), PlatformError> {
    let pre_seq = crate::clipboard_sequence_number();
    let _write_guard = pre_seq.map(|_| suppressor.begin_write());
    let result = clear_clipboard();
    if result.is_ok() && pre_seq.is_some() {
        let post_seq = crate::clipboard_sequence_number();
        suppressor.suppress_sequence_range(pre_seq, post_seq, SEQUENCE_SUPPRESS_TTL);
    }
    result
}

pub fn write_clipboard_payload(
    payload: &ClipboardPayload,
    suppressor: &SelfWriteSuppressor,
) -> Result<(), PlatformError> {
    let pre_seq = crate::clipboard_sequence_number();
    let _write_guard = pre_seq.map(|_| suppressor.begin_write());

    // On platforms without an OS clipboard sequence counter (Linux), arm precise content
    // fingerprints (never a blanket wildcard) before writing so self-capture is skipped without
    // swallowing unrelated user copies that follow immediately.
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
                write_image_png_to_clipboard(&ctx, png_bytes)?;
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
            let post_seq = crate::clipboard_sequence_number();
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

fn read_clipboard_payload(
    ctx: &ClipboardContext,
    source_app_name: Option<&str>,
    source_app_id: Option<&str>,
) -> Option<(ClipboardPayload, String)> {
    let formats = ctx.available_formats().unwrap_or_default();
    match read_clipboard_payload_outcome(ctx, source_app_name, source_app_id, &formats) {
        ClipboardReadOutcome::Captured(payload, hash) => Some((payload, hash)),
        ClipboardReadOutcome::Skipped
        | ClipboardReadOutcome::Empty
        | ClipboardReadOutcome::TransientFailure => None,
    }
}

fn read_clipboard_payload_outcome(
    ctx: &ClipboardContext,
    source_app_name: Option<&str>,
    source_app_id: Option<&str>,
    formats: &[String],
) -> ClipboardReadOutcome {
    let skip_deferred_image =
        should_skip_deferred_image_read(crate::has_deferred_word_link_object(), formats);

    // 1. Files copied from Explorer/Finder or IM apps (WeChat/QQ/Feishu/DingTalk/Telegram).
    // Only promote a single local image file into `ClipboardPayload::Image` when it originates
    // from an IM/collaboration app (or its local image cache folder). File manager operations
    // (Explorer/Finder bulk or single-file copy/move) stay lightweight `ClipboardPayload::Files`
    // path references with zero file I/O or memory duplication.
    if ctx.has(ContentFormat::Files)
        && let Ok(files) = ctx.get_files()
        && !files.is_empty()
    {
        if files.len() == 1
            && let Some(img_path) = normalize_local_file_path(&files[0])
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
            if !skip_deferred_image && let Some((payload, hash)) = read_clipboard_image_payload(ctx)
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

    let (plain, html, rtf) = match crate::read_atomic_text_snapshot(MAX_CLIP_TEXT_BYTES) {
        AtomicTextSnapshotResult::Snapshot(snapshot) => {
            match resolve_atomic_text_snapshot(
                snapshot,
                || match crate::read_atomic_text_snapshot(MAX_CLIP_TEXT_BYTES) {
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
        || read_clipboard_image_payload(ctx),
    )
}

fn read_clipboard_image_payload(ctx: &ClipboardContext) -> Option<(ClipboardPayload, String)> {
    if !ctx.has(ContentFormat::Image) {
        return None;
    }

    let native_png = read_native_png_bytes(ctx);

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

/// Returns `true` when the active source window is an OS/desktop file manager whose file
/// copy/paste operations (`ContentFormat::Files`) should not pollute clipboard history.
pub fn is_file_manager_app(source_app_name: Option<&str>, source_app_id: Option<&str>) -> bool {
    [source_app_name, source_app_id]
        .into_iter()
        .flatten()
        .any(|raw| {
            let lower = raw.trim().to_ascii_lowercase();
            let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
            FILE_MANAGER_APP_KEYWORDS.iter().any(|kw| {
                stem == *kw
                    || stem.ends_with(&format!("\\{kw}"))
                    || stem.ends_with(&format!("/{kw}"))
            })
        })
}

/// Returns `true` when a single copied image file originates from an IM/collaboration app
/// (or its local cache directory) and should be promoted into `ClipboardPayload::Image`.
/// Explorer/Finder file copies return `false` so bulk/single file transfers never bloat RAM/disk.
pub fn should_promote_image_file_to_image(
    source_app_name: Option<&str>,
    source_app_id: Option<&str>,
    path: &std::path::Path,
) -> bool {
    let matches_im_app = [source_app_name, source_app_id]
        .into_iter()
        .flatten()
        .any(|s| {
            let lower = s.to_ascii_lowercase();
            IM_APP_KEYWORDS.iter().any(|kw| lower.contains(kw))
        });
    if matches_im_app {
        return true;
    }
    let path_lower = path.to_string_lossy().to_ascii_lowercase();
    IM_CACHE_PATH_HINTS
        .iter()
        .any(|hint| path_lower.contains(hint))
}

/// Returns `true` when `path` carries a common raster image extension copied by IM apps
/// (QQ, WeChat, Feishu/Lark, DingTalk, Enterprise WeChat, Telegram, Explorer, etc.).
pub fn is_supported_image_file_path(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff"
    )
}

fn percent_decode_uri_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn normalize_local_file_path(raw: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let decoded;
    let cleaned = if let Some(rest) = trimmed.strip_prefix("file:///") {
        let raw_slice = if rest.as_bytes().get(1) == Some(&b':') {
            rest
        } else {
            &trimmed["file://".len()..]
        };
        decoded = percent_decode_uri_path(raw_slice);
        decoded.as_str()
    } else if let Some(rest) = trimmed.strip_prefix("file://") {
        decoded = percent_decode_uri_path(rest);
        decoded.as_str()
    } else {
        trimmed
    };
    let path = std::path::PathBuf::from(cleaned);
    if is_supported_image_file_path(&path) {
        Some(path)
    } else {
        None
    }
}

/// Extracts a single local image file path from a clipboard payload so file-backed images
/// copied from QQ, WeChat, Feishu/Lark, DingTalk, and similar apps automatically run OCR.
pub fn single_image_file_path_from_payload(
    payload: &ClipboardPayload,
) -> Option<std::path::PathBuf> {
    match payload {
        ClipboardPayload::Files { paths } if paths.len() == 1 => {
            normalize_local_file_path(&paths[0])
        }
        ClipboardPayload::Text { plain } => {
            let path = normalize_local_file_path(plain)?;
            path.is_file().then_some(path)
        }
        _ => None,
    }
}

fn read_bounded_image_file_bytes(path: &std::path::Path) -> Option<Vec<u8>> {
    for attempt in 0..IMAGE_FILE_READ_ATTEMPTS {
        if let Ok(meta) = std::fs::metadata(path) {
            if !meta.is_file() || meta.len() > MAX_IMAGE_FILE_OCR_BYTES {
                return None;
            }
            if meta.len() > 0
                && let Ok(raw) = std::fs::read(path)
                && !raw.is_empty()
            {
                return Some(raw);
            }
        }
        if attempt + 1 < IMAGE_FILE_READ_ATTEMPTS {
            thread::sleep(IMAGE_FILE_READ_RETRY_DELAY);
        }
    }
    None
}

/// Reads a local image file (`<= 16 MiB`, `<= 25 MP`) with strict OOM decode guards and returns
/// PNG-encoded bytes along with `(width, height)`. Valid PNG files are returned zero-copy;
/// oversized non-PNG chat photos are downscaled within `MAX_REENCODED_IMAGE_EDGE` to keep
/// memory and encrypted storage compact while preserving OCR legibility.
pub fn load_image_file_as_png_with_dims(path: &std::path::Path) -> Option<(Vec<u8>, u32, u32)> {
    if !is_supported_image_file_path(path) {
        return None;
    }
    let raw = read_bounded_image_file_bytes(path)?;
    if let Some((w, h)) = read_png_ihdr_dimensions(&raw) {
        return dimensions_within_decode_budget(w, h).then_some((raw, w, h));
    }

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);

    let mut header_reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    header_reader.limits(limits.clone());
    let (raw_w, raw_h) = header_reader.into_dimensions().ok()?;
    if !dimensions_within_decode_budget(raw_w, raw_h) {
        tracing::warn!(
            width = raw_w,
            height = raw_h,
            "skipping oversized image file decode to prevent OOM"
        );
        return None;
    }

    let mut decode_reader = image::ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    decode_reader.limits(limits);
    let mut dyn_img = decode_reader.decode().ok()?;
    if dyn_img.width().max(dyn_img.height()) > MAX_REENCODED_IMAGE_EDGE {
        dyn_img = dyn_img.resize(
            MAX_REENCODED_IMAGE_EDGE,
            MAX_REENCODED_IMAGE_EDGE,
            image::imageops::FilterType::Triangle,
        );
    }
    let width = dyn_img.width();
    let height = dyn_img.height();
    let mut cursor = Cursor::new(Vec::new());
    dyn_img.write_to(&mut cursor, ImageFormat::Png).ok()?;
    Some((cursor.into_inner(), width, height))
}

/// Reads a local image file (`<= 16 MiB`) and returns PNG-encoded bytes suitable for OCR.
/// Valid PNG files are returned zero-copy without re-encoding.
pub fn load_image_file_as_png_bytes(path: &std::path::Path) -> Option<Vec<u8>> {
    load_image_file_as_png_with_dims(path).map(|(bytes, _, _)| bytes)
}

#[cfg(test)]
mod tests {
    use super::codec::PNG_MAGIC_HEADER;
    use super::*;

    #[test]
    fn single_image_file_path_detects_im_image_files_and_rejects_multi_or_non_image() {
        let single_jpg = ClipboardPayload::Files {
            paths: vec![r"C:\Users\Demo\WeChat Files\img_001.JPG".to_owned()],
        };
        assert_eq!(
            single_image_file_path_from_payload(&single_jpg),
            Some(std::path::PathBuf::from(
                r"C:\Users\Demo\WeChat Files\img_001.JPG"
            ))
        );

        let single_file_uri = ClipboardPayload::Files {
            paths: vec!["file:///C:/Users/Demo/Lark/%E6%88%AA%E5%9B%BE%2001.webp".to_owned()],
        };
        assert_eq!(
            single_image_file_path_from_payload(&single_file_uri),
            Some(std::path::PathBuf::from("C:/Users/Demo/Lark/截图 01.webp"))
        );

        let multi = ClipboardPayload::Files {
            paths: vec!["a.png".to_owned(), "b.png".to_owned()],
        };
        assert!(single_image_file_path_from_payload(&multi).is_none());

        let pdf = ClipboardPayload::Files {
            paths: vec![r"C:\Docs\report.pdf".to_owned()],
        };
        assert!(single_image_file_path_from_payload(&pdf).is_none());
    }

    #[test]
    fn loads_single_local_jpeg_and_png_image_files_with_dimensions() {
        let dir =
            std::env::temp_dir().join(format!("clipboardx-img-file-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let jpg_path = dir.join("chat_photo.jpg");
        let png_path = dir.join("chat_shot.png");

        let img = image::RgbImage::from_pixel(12, 8, image::Rgb([40, 120, 240]));
        assert!(img.save_with_format(&jpg_path, ImageFormat::Jpeg).is_ok());
        assert!(img.save_with_format(&png_path, ImageFormat::Png).is_ok());

        let loaded_jpg = load_image_file_as_png_with_dims(&jpg_path);
        assert!(loaded_jpg.is_some());
        if let Some((png_bytes, w, h)) = loaded_jpg {
            assert!(png_bytes.starts_with(PNG_MAGIC_HEADER));
            assert_eq!((w, h), (12, 8));
        }

        let loaded_png = load_image_file_as_png_with_dims(&png_path);
        assert!(loaded_png.is_some());
        if let Some((png_bytes, w, h)) = loaded_png {
            assert!(png_bytes.starts_with(PNG_MAGIC_HEADER));
            assert_eq!((w, h), (12, 8));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn promotes_only_im_chat_images_and_guards_decompression_bombs() {
        let im_path = std::path::Path::new(r"E:\xwechat_files\wxid_demo\photo.jpg");
        let explorer_path = std::path::Path::new(r"C:\Users\Demo\Pictures\holiday.jpg");

        assert!(should_promote_image_file_to_image(
            Some("Weixin"),
            None,
            explorer_path
        ));
        assert!(should_promote_image_file_to_image(
            Some("QQ"),
            None,
            explorer_path
        ));
        assert!(should_promote_image_file_to_image(
            Some("Feishu"),
            None,
            explorer_path
        ));
        assert!(should_promote_image_file_to_image(None, None, im_path));
        assert!(!should_promote_image_file_to_image(
            Some("explorer"),
            None,
            explorer_path
        ));
        assert!(is_file_manager_app(Some("explorer"), None));
        assert!(is_file_manager_app(Some("Explorer.exe"), None));
        assert!(is_file_manager_app(Some("Finder"), None));
        assert!(!is_file_manager_app(Some("Weixin"), None));
        assert!(!is_file_manager_app(Some("Code"), None));

        assert!(dimensions_within_decode_budget(3840, 2160));
        assert!(!dimensions_within_decode_budget(10_000, 10_000));
        assert!(!dimensions_within_decode_budget(15_000, 100));
    }

    #[test]
    fn clipboard_retry_recovers_from_transient_lock_and_bounds_attempts() {
        let mut calls = 0usize;
        let mut sleeps = Vec::new();
        let ok = retry_clipboard_op_with(
            CLIPBOARD_LOCK_MAX_ATTEMPTS,
            CLIPBOARD_LOCK_RETRY_DELAY,
            || {
                calls += 1;
                if calls < 4 { Err("busy") } else { Ok("ready") }
            },
            |d| sleeps.push(d),
        );
        assert_eq!(ok, Ok("ready"));
        assert_eq!(calls, 4);
        assert_eq!(sleeps, vec![CLIPBOARD_LOCK_RETRY_DELAY; 3]);

        let mut fail_calls = 0usize;
        let mut fail_sleeps = 0usize;
        let err: Result<(), &str> = retry_clipboard_op_with(
            CLIPBOARD_LOCK_MAX_ATTEMPTS,
            CLIPBOARD_LOCK_RETRY_DELAY,
            || {
                fail_calls += 1;
                Err("locked")
            },
            |_| fail_sleeps += 1,
        );
        assert_eq!(err, Err("locked"));
        assert_eq!(fail_calls, CLIPBOARD_LOCK_MAX_ATTEMPTS);
        assert_eq!(fail_sleeps, CLIPBOARD_LOCK_MAX_ATTEMPTS - 1);
    }

    #[test]
    fn watcher_restart_backoff_scales_and_caps() {
        assert_eq!(next_watcher_backoff_ms(0), 250);
        assert_eq!(next_watcher_backoff_ms(1), 500);
        assert_eq!(next_watcher_backoff_ms(2), 1_000);
        assert_eq!(next_watcher_backoff_ms(3), 2_000);
        assert_eq!(next_watcher_backoff_ms(99), 2_000);
    }
}
