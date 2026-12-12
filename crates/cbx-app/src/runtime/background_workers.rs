//! Background worker threads for asynchronous global hotkey portal registration,
//! clipboard event capture, subprocess-isolated OCR, periodic zero-telemetry update checks,
//! and single-instance wakeup / OTP / retention / dual-channel image staging maintenance.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cbx_engine::{
    ClipboardCoalescer, CoalesceDecision, CoreEngineActor, DEFAULT_IMAGE_STAGING_MAX_BYTES,
    DEFAULT_IMAGE_STAGING_MAX_FILES, DEFAULT_IMAGE_STAGING_MIN_AGE_SECS, ImagePasteStaging,
};
use cbx_model::UpdateClient;
use cbx_model::{
    AppConfig, ClipItemId, ClipKind, ClipboardPayload, HotkeyEventKind, SingleInstanceWakeup,
    SoundCue, UpdateChannel,
};
use cbx_ocr::{ChildCommandConfigurator, resolve_active_provider_with_configurator};
use cbx_platform::{
    CaptureGate, ClipboardWatchSubscription, HotkeySubscription, PlatformBundle,
    clear_stale_single_instance_wakeup, load_image_file_as_png_bytes, poll_single_instance_wakeup,
    single_image_file_path_from_payload,
};
use cbx_shell_fsm::SequentialPasteQueue;
use cbx_updater::GitHubUpdateClient;

use super::confidential_scrubber::ConfidentialClipboardScrubber;
use super::config_persister::should_skip_captured_payload;
use super::{UiEvent, UiWakeupSlot, UpdateStatus, trigger_ui_wakeup};

const NATIVE_OCR_WORKER_TIMEOUT: Duration = Duration::from_secs(30);
const UPDATE_CHECK_STARTUP_DELAY: Duration = Duration::from_secs(15);
const UPDATE_CHECK_RETRY_DELAY: Duration = Duration::from_secs(180);
const UPDATE_CHECK_PERIODIC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

enum WorkerHotkeyCommand {
    Poll(mpsc::SyncSender<Option<HotkeyEventKind>>),
    Shutdown,
}

/// Pure-safe [`HotkeySubscription`] proxy keeping a potentially `!Send` OS subscription handle
/// on the background worker thread that performed blocking XDG Desktop Portal D-Bus shortcut
/// registration, preventing cold-start UI freezes on Wayland sessions.
pub(crate) struct WorkerOwnedHotkeySubscription {
    ready: Arc<AtomicBool>,
    hook_active: Arc<AtomicBool>,
    cmd_tx: Mutex<Sender<WorkerHotkeyCommand>>,
}

impl WorkerOwnedHotkeySubscription {
    pub(crate) fn spawn<F>(register_fn: F, on_ready: impl FnOnce() + Send + 'static) -> Self
    where
        F: FnOnce() -> Result<Box<dyn HotkeySubscription>, cbx_model::PlatformError>
            + Send
            + 'static,
    {
        let ready = Arc::new(AtomicBool::new(false));
        let hook_active = Arc::new(AtomicBool::new(false));
        let ready_worker = Arc::clone(&ready);
        let hook_worker = Arc::clone(&hook_active);
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerHotkeyCommand>();

        let _ = thread::Builder::new()
            .name("clipboardx-portal-hotkey-init".to_owned())
            .spawn(move || {
                let sub = match register_fn() {
                    Ok(sub) => sub,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "asynchronous global hotkey registration partially unavailable"
                        );
                        return;
                    }
                };
                if matches!(cmd_rx.try_recv(), Ok(WorkerHotkeyCommand::Shutdown)) {
                    drop(sub);
                    return;
                }
                hook_worker.store(sub.is_system_hook_active(), Ordering::Release);
                ready_worker.store(true, Ordering::Release);
                on_ready();

                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        WorkerHotkeyCommand::Poll(reply_tx) => {
                            let _ = reply_tx.send(sub.poll_event());
                        }
                        WorkerHotkeyCommand::Shutdown => break,
                    }
                }
                drop(sub);
            });

        Self {
            ready,
            hook_active,
            cmd_tx: Mutex::new(cmd_tx),
        }
    }
}

impl HotkeySubscription for WorkerOwnedHotkeySubscription {
    fn poll_event(&self) -> Option<HotkeyEventKind> {
        if !self.ready.load(Ordering::Acquire) {
            return None;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let sent = self
            .cmd_tx
            .lock()
            .ok()
            .is_some_and(|tx| tx.send(WorkerHotkeyCommand::Poll(reply_tx)).is_ok());
        if !sent {
            return None;
        }
        reply_rx
            .recv_timeout(Duration::from_millis(20))
            .ok()
            .flatten()
    }

    fn is_system_hook_active(&self) -> bool {
        self.hook_active.load(Ordering::Acquire)
    }
}

impl Drop for WorkerOwnedHotkeySubscription {
    fn drop(&mut self) {
        if let Ok(tx) = self.cmd_tx.lock() {
            let _ = tx.send(WorkerHotkeyCommand::Shutdown);
        }
    }
}

pub(crate) struct ClipboardWatcherDeps {
    pub(crate) platform: Arc<PlatformBundle>,
    pub(crate) gate: CaptureGate,
    pub(crate) engine: CoreEngineActor,
    pub(crate) config: Arc<Mutex<AppConfig>>,
    pub(crate) paused: Arc<AtomicBool>,
    pub(crate) ocr_tx: Sender<ClipItemId>,
    pub(crate) ocr_in_flight: Arc<Mutex<HashSet<ClipItemId>>>,
    pub(crate) paste_queue: Arc<Mutex<SequentialPasteQueue>>,
    pub(crate) ui_tx: Sender<UiEvent>,
    pub(crate) ui_wakeup: UiWakeupSlot,
}

/// Starts the background OS clipboard watcher with duplicate-burst coalescing, sensitive/regex
/// skip evaluation, continuous paste-queue recording, automatic image OCR queueing, and post-image
/// working-set trimming.
pub(crate) fn start_background_clipboard_watcher(
    deps: ClipboardWatcherDeps,
) -> Option<Box<dyn ClipboardWatchSubscription>> {
    let ClipboardWatcherDeps {
        platform,
        gate,
        engine,
        config,
        paused,
        ocr_tx,
        ocr_in_flight,
        paste_queue,
        ui_tx,
        ui_wakeup,
    } = deps;
    let platform_for_watch = Arc::clone(&platform);
    let coalescer = Arc::new(Mutex::new(ClipboardCoalescer::default()));

    match platform.start_clipboard_watcher(
        gate,
        Box::new(move |event| {
            if paused.load(Ordering::Acquire) {
                return;
            }
            let fingerprint = payload_coalesce_fingerprint(&event.payload);
            if let Ok(mut guard) = coalescer.lock()
                && matches!(
                    guard.evaluate(
                        &fingerprint,
                        event.source_app_name.as_deref(),
                        event.captured_at_ms
                    ),
                    CoalesceDecision::DropDuplicate
                )
            {
                return;
            }
            let cfg_snap = config
                .lock()
                .map(|c| c.clone())
                .unwrap_or_else(|_| AppConfig::default());
            if should_skip_captured_payload(&event.payload, &cfg_snap) {
                return;
            }
            let is_image_event = event.payload.kind() == ClipKind::Image;
            match engine.ingest_event(event) {
                Ok(Some(id)) => {
                    let auto_enqueued = paste_queue
                        .lock()
                        .map(|mut q| q.on_captured_clip(id))
                        .unwrap_or(false);
                    if auto_enqueued {
                        let _ = ui_tx.send(UiEvent::HistoryUpdated);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                    if is_image_event && cfg_snap.auto_ocr_native {
                        if let Ok(mut set) = ocr_in_flight.lock() {
                            set.insert(id);
                        }
                        let _ = ocr_tx.send(id);
                    }
                    if is_image_event {
                        platform_for_watch.system.trim_allocator_caches();
                    }
                    if cfg_snap.sound_on_copy {
                        platform_for_watch
                            .system
                            .play_sound_cue(SoundCue::CopyCaptured);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "clipboard event ingestion failed");
                }
            }
        }),
    ) {
        Ok(handle) => Some(handle),
        Err(err) => {
            tracing::warn!(error = %err, "clipboard watcher initialization failed");
            None
        }
    }
}

/// Fast, zero-dependency 64-bit FNV-1a payload fingerprint for `ClipboardCoalescer` debouncing.
fn payload_coalesce_fingerprint(payload: &ClipboardPayload) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    match payload {
        ClipboardPayload::Text { plain } => {
            mix(b"T:");
            mix(plain.as_bytes());
            format!("t:{}:{hash:016x}", plain.len())
        }
        ClipboardPayload::RichText { plain, html, rtf } => {
            mix(b"R:");
            mix(plain.as_bytes());
            if let Some(h) = html {
                mix(h.as_bytes());
            }
            if let Some(r) = rtf {
                mix(r.as_bytes());
            }
            format!("r:{}:{hash:016x}", plain.len())
        }
        ClipboardPayload::Image {
            png_bytes,
            width,
            height,
        } => {
            mix(b"I:");
            mix(&width.to_le_bytes());
            mix(&height.to_le_bytes());
            mix(png_bytes);
            format!("i:{width}x{height}:{}:{hash:016x}", png_bytes.len())
        }
        ClipboardPayload::Files { paths } => {
            mix(b"F:");
            for p in paths {
                mix(p.as_bytes());
                mix(b"\0");
            }
            format!("f:{}:{hash:016x}", paths.len())
        }
    }
}

fn next_periodic_update_delay(is_first_attempt: bool, failed: bool) -> Duration {
    if is_first_attempt && failed {
        UPDATE_CHECK_RETRY_DELAY
    } else {
        UPDATE_CHECK_PERIODIC_INTERVAL
    }
}

pub(super) fn spawn_periodic_update_check(
    platform: Arc<PlatformBundle>,
    config: Arc<Mutex<AppConfig>>,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-periodic-update".to_owned())
        .spawn(move || {
            let mut next_sleep = UPDATE_CHECK_STARTUP_DELAY;
            let mut is_first_attempt = true;

            loop {
                thread::sleep(next_sleep);

                let (enabled, channel, ignored_version) = config
                    .lock()
                    .map(|c| {
                        (
                            c.background_auto_update,
                            c.update_channel,
                            c.ignored_update_version.clone(),
                        )
                    })
                    .unwrap_or((false, UpdateChannel::Stable, None));

                let already_actionable = status_arc.lock().is_ok_and(|s| {
                    matches!(
                        *s,
                        UpdateStatus::Checking
                            | UpdateStatus::Available(_)
                            | UpdateStatus::Downloading(_)
                            | UpdateStatus::ReadyToRestart { .. }
                    )
                });

                if !enabled || already_actionable {
                    is_first_attempt = false;
                    next_sleep = UPDATE_CHECK_PERIODIC_INTERVAL;
                    continue;
                }

                let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
                let failed = match client.check_latest(channel) {
                    Ok(Some(info)) => {
                        let clean_found = info.version.trim().trim_start_matches(['v', 'V']);
                        let is_ignored = ignored_version.as_deref().is_some_and(|ign| {
                            ign.trim()
                                .trim_start_matches(['v', 'V'])
                                .eq_ignore_ascii_case(clean_found)
                        });
                        if !is_ignored {
                            if let Ok(mut s) = status_arc.lock() {
                                *s = UpdateStatus::Available(info);
                            }
                            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                            trigger_ui_wakeup(&ui_wakeup);
                        }
                        false
                    }
                    Ok(None) => false,
                    Err(err) => {
                        tracing::debug!(error = %err, "background update check skipped");
                        true
                    }
                };

                platform.system.trim_allocator_caches();
                next_sleep = next_periodic_update_delay(is_first_attempt, failed);
                is_first_attempt = false;
            }
        })
        .ok();
}

/// Prunes `data_dir/paste_staging` against the default file-count and total-byte budgets while
/// protecting recently staged `.png` files modified within the minimum protection window.
pub(super) fn prune_paste_staging_dir(data_dir: &Path) -> usize {
    ImagePasteStaging::prune_budget(
        &data_dir.join("paste_staging"),
        DEFAULT_IMAGE_STAGING_MAX_FILES,
        DEFAULT_IMAGE_STAGING_MAX_BYTES,
        DEFAULT_IMAGE_STAGING_MIN_AGE_SECS,
    )
}

/// Reclaims stale transient disk caches under `data_dir` and `updates_dir`:
/// - oversized or expired inactive diagnostic logs (via [`crate::logging::prune_inactive_logs_to_budget`]),
/// - aged image paste staging files (`paste_staging/`),
/// - stale update installer downloads/staging entries older than one hour (`updates/`).
///
/// Active daily log handles and in-flight downloads are never disturbed. Returns total bytes reclaimed.
pub(crate) fn prune_transient_disk_caches(data_dir: &Path, updates_dir: &Path) -> u64 {
    let staging_dir = data_dir.join("paste_staging");
    let before_aux = super::dir_size(&staging_dir).saturating_add(super::dir_size(updates_dir));
    let logs_reclaimed = crate::logging::prune_inactive_logs_to_budget(&data_dir.join("logs"));
    let _ = prune_paste_staging_dir(data_dir);
    let _ = cbx_updater::prune_stale_updates_dir(updates_dir, Duration::from_secs(60 * 60));
    let after_aux = super::dir_size(&staging_dir).saturating_add(super::dir_size(updates_dir));
    logs_reclaimed.saturating_add(before_aux.saturating_sub(after_aux))
}

pub(super) fn spawn_background_maintenance(
    platform: Arc<PlatformBundle>,
    engine: CoreEngineActor,
    config: Arc<Mutex<AppConfig>>,
    confidential_scrubber: ConfidentialClipboardScrubber,
    data_dir: PathBuf,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    clear_stale_single_instance_wakeup(&data_dir);
    thread::Builder::new()
        .name("clipboardx-maintenance".to_owned())
        .spawn(move || {
            let mut ticks: u64 = 0;
            loop {
                thread::sleep(Duration::from_millis(280));
                ticks = ticks.wrapping_add(1);
                let _ = confidential_scrubber.poll_and_scrub_due(&platform);
                if let Some(signal) = poll_single_instance_wakeup(&data_dir) {
                    let ev = match signal {
                        SingleInstanceWakeup::Toggle => UiEvent::TogglePanelFromCli,
                        SingleInstanceWakeup::Wake => UiEvent::ActivateExistingInstance,
                    };
                    let _ = ui_tx.send(ev);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                if ticks.is_multiple_of(7)
                    && engine.snapshot_handle().load().vault_unlocked
                    && let Ok(true) = engine.expire_vault_if_timed_out()
                {
                    let _ = ui_tx.send(UiEvent::HistoryUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                if ticks.is_multiple_of(18) {
                    let otp_ttl = config
                        .lock()
                        .map(|c| c.auto_expire_otp_seconds)
                        .unwrap_or(0);
                    if otp_ttl > 0
                        && let Ok(burned) = engine.purge_expired_otp()
                        && burned > 0
                    {
                        let _ = ui_tx.send(UiEvent::HistoryUpdated);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                }
                if ticks == 30 || ticks.is_multiple_of(6400) {
                    if let Ok(pruned) = engine.prune_retention()
                        && pruned > 0
                    {
                        let _ = ui_tx.send(UiEvent::HistoryUpdated);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                    let _ = prune_transient_disk_caches(&data_dir, &data_dir.join("updates"));
                    platform.system.trim_allocator_caches();
                }
            }
        })
        .ok();
}

pub(crate) struct OcrWorkerDeps {
    pub(crate) platform: Arc<PlatformBundle>,
    pub(crate) engine: CoreEngineActor,
    pub(crate) config: Arc<Mutex<AppConfig>>,
    pub(crate) plugins_dir: PathBuf,
    pub(crate) ocr_in_flight: Arc<Mutex<HashSet<ClipItemId>>>,
    pub(crate) ui_tx: Sender<UiEvent>,
    pub(crate) ui_wakeup: UiWakeupSlot,
}

pub(crate) fn spawn_background_ocr_worker(deps: OcrWorkerDeps, ocr_rx: Receiver<ClipItemId>) {
    let OcrWorkerDeps {
        platform,
        engine,
        config,
        plugins_dir,
        ocr_in_flight,
        ui_tx,
        ui_wakeup,
    } = deps;
    thread::Builder::new()
        .name("clipboardx-ocr-worker".to_owned())
        .spawn(move || {
            let system_for_hook = Arc::clone(&platform.system);
            let cmd_hook: ChildCommandConfigurator = Arc::new(move |cmd| {
                system_for_hook.configure_background_child_command(cmd);
            });

            while let Ok(item_id) = ocr_rx.recv() {
                {
                    let ocr_png_bytes = match engine.load_paste_payload(item_id, false) {
                        Ok(ClipboardPayload::Image { png_bytes, .. }) => Some(png_bytes),
                        Ok(payload) => single_image_file_path_from_payload(&payload)
                            .and_then(|path| load_image_file_as_png_bytes(&path)),
                        Err(_) => None,
                    };
                    let recognized = if let Some(png_bytes) = ocr_png_bytes {
                        let active_plugin =
                            config.lock().ok().and_then(|c| c.active_ocr_plugin.clone());
                        if active_plugin.is_none() && platform.capabilities().os_kind().is_windows()
                        {
                            run_isolated_native_ocr(&platform, &png_bytes)
                        } else {
                            let provider = resolve_active_provider_with_configurator(
                                active_plugin.as_deref(),
                                &plugins_dir,
                                platform.system.native_ocr_provider(),
                                Some(Arc::clone(&cmd_hook)),
                            );
                            if provider.is_available() {
                                provider
                                    .recognize_png(&png_bytes, None)
                                    .ok()
                                    .map(|out| out.full_text)
                            } else {
                                tracing::info!(
                                    item_id = item_id.0,
                                    provider = provider.display_name(),
                                    "OCR skipped because no available engine is configured"
                                );
                                None
                            }
                        }
                    } else {
                        None
                    };

                    if let Ok(mut set) = ocr_in_flight.lock() {
                        set.remove(&item_id);
                    }
                    if let Some(full_text) = recognized
                        && !full_text.trim().is_empty()
                        && let Err(err) = engine.update_ocr_text(item_id, full_text)
                    {
                        tracing::warn!(error = %err, "failed to store OCR text");
                    }
                    let _ = ui_tx.send(UiEvent::HistoryUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                platform.system.trim_allocator_caches();
            }
        })
        .ok();
}

fn run_child_with_stdin_and_timeout(
    mut child: std::process::Child,
    input: Vec<u8>,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    use std::io::{Read, Write};

    let writer = child.stdin.take().map(|mut stdin| {
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
            let _ = stdin.flush();
        })
    });
    let stdout_reader = child.stdout.take().map(|mut stdout| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_reader = child.stderr.take().map(|mut stderr| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            buf
        })
    });

    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = writer {
                        let _ = h.join();
                    }
                    if let Some(h) = stdout_reader {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_reader {
                        let _ = h.join();
                    }
                    return Err(format!(
                        "isolated native OCR worker timed out after {}s",
                        timeout.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait for native OCR worker failed: {err}"));
            }
        }
    };

    if let Some(h) = writer {
        let _ = h.join();
    }
    let stdout = stdout_reader
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_reader
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn run_isolated_native_ocr(platform: &PlatformBundle, png_bytes: &[u8]) -> Option<String> {
    use std::process::{Command, Stdio};

    let fallback_in_process = |bytes: &[u8]| {
        platform
            .system
            .native_ocr_provider()
            .recognize_png(bytes, None)
            .ok()
            .map(|out| out.full_text.trim().to_owned())
            .filter(|t| !t.is_empty())
    };

    let Ok(exe) = std::env::current_exe() else {
        return fallback_in_process(png_bytes);
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--native-ocr-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    platform.system.configure_background_child_command(&mut cmd);

    let Ok(child) = cmd.spawn() else {
        return fallback_in_process(png_bytes);
    };
    let output = match run_child_with_stdin_and_timeout(
        child,
        png_bytes.to_vec(),
        NATIVE_OCR_WORKER_TIMEOUT,
    ) {
        Ok(output) => output,
        Err(err) => {
            tracing::warn!(error = %err, "isolated native OCR worker aborted");
            return None;
        }
    };
    if !output.status.success() {
        let err_msg = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        tracing::warn!(
            code = output.status.code(),
            error = %err_msg,
            "isolated native OCR worker exited with failure"
        );
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn periodic_update_check_delay_policy_retries_startup_failure_then_runs_every_six_hours() {
        assert_eq!(UPDATE_CHECK_STARTUP_DELAY, Duration::from_secs(15));
        assert_eq!(
            next_periodic_update_delay(true, true),
            Duration::from_secs(180)
        );
        assert_eq!(
            next_periodic_update_delay(true, false),
            Duration::from_secs(6 * 60 * 60)
        );
        assert_eq!(
            next_periodic_update_delay(false, true),
            Duration::from_secs(6 * 60 * 60)
        );
        assert_eq!(
            next_periodic_update_delay(false, false),
            Duration::from_secs(6 * 60 * 60)
        );
    }

    #[test]
    fn worker_owned_hotkey_subscription_bridges_non_send_handle_without_blocking_caller() {
        struct NonSendStubSub {
            _not_send: Rc<()>,
            fired: AtomicBool,
            dropped: Arc<AtomicBool>,
        }

        impl HotkeySubscription for NonSendStubSub {
            fn poll_event(&self) -> Option<HotkeyEventKind> {
                if !self.fired.swap(true, Ordering::AcqRel) {
                    Some(HotkeyEventKind::TogglePanelPressed)
                } else {
                    None
                }
            }

            fn is_system_hook_active(&self) -> bool {
                true
            }
        }

        impl Drop for NonSendStubSub {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::Release);
            }
        }

        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);
        let dropped = Arc::new(AtomicBool::new(false));
        let dropped_in_worker = Arc::clone(&dropped);

        let proxy = WorkerOwnedHotkeySubscription::spawn(
            move || {
                let _ = release_rx.recv_timeout(Duration::from_secs(2));
                Ok(Box::new(NonSendStubSub {
                    _not_send: Rc::new(()),
                    fired: AtomicBool::new(false),
                    dropped: dropped_in_worker,
                }))
            },
            move || {
                let _ = ready_tx.send(());
            },
        );

        assert_eq!(proxy.poll_event(), None);
        assert!(!proxy.is_system_hook_active());

        let _ = release_tx.send(());
        assert!(ready_rx.recv_timeout(Duration::from_secs(2)).is_ok());

        assert!(proxy.is_system_hook_active());
        assert_eq!(
            proxy.poll_event(),
            Some(HotkeyEventKind::TogglePanelPressed)
        );
        assert_eq!(proxy.poll_event(), None);

        drop(proxy);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !dropped.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(dropped.load(Ordering::Acquire));
    }

    #[test]
    fn prune_paste_staging_dir_preserves_freshly_staged_png() {
        let dir = std::env::temp_dir().join(format!(
            "cbx_bg_staging_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let staged = ImagePasteStaging::stage_png(&dir.join("paste_staging"), b"\x89PNG\r\n\x1a\n");
        assert!(staged.is_ok());
        assert_eq!(prune_paste_staging_dir(&dir), 0);
        if let Ok(path) = staged {
            assert!(path.is_file());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_transient_disk_caches_reclaims_oversized_legacy_logs_while_keeping_fresh_updates() {
        let dir = std::env::temp_dir().join(format!(
            "cbx_bg_transient_prune_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let logs_dir = dir.join("logs");
        let updates_dir = dir.join("updates");
        assert!(std::fs::create_dir_all(&logs_dir).is_ok());
        assert!(std::fs::create_dir_all(&updates_dir).is_ok());

        let oversized_log = logs_dir.join("clipboardx.log.2026-12-06");
        let oversized_len = (crate::logging::MAX_LOG_BYTES_PER_DAY as usize) + 1024;
        assert!(std::fs::write(&oversized_log, vec![b'E'; oversized_len]).is_ok());

        let fresh_part = updates_dir.join(".unverified-release-0.8.7-1-0.part");
        assert!(std::fs::write(&fresh_part, b"in-flight").is_ok());

        let reclaimed = prune_transient_disk_caches(&dir, &updates_dir);
        assert!(reclaimed >= oversized_len as u64);
        assert!(!oversized_log.exists());
        assert!(fresh_part.is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
