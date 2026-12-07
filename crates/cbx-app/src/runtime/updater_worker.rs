//! Background workers for zero-telemetry software update checks, RapidOCR plugin downloads,
//! subprocess-isolated native OCR, and single-instance wakeup / OTP / retention maintenance.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cbx_engine::CoreEngineActor;
use cbx_model::{
    AppConfig, ClipItemId, ClipboardPayload, SingleInstanceWakeup, UpdateChannel, UpdateClient,
    UpdateReleaseInfo,
};
use cbx_ocr::{
    ChildCommandConfigurator, InstalledOcrPlugin, OcrPluginManager,
    resolve_active_provider_with_configurator,
};
use cbx_platform_bundle::{
    PlatformBundle, clear_stale_single_instance_wakeup, load_image_file_as_png_bytes,
    poll_single_instance_wakeup, single_image_file_path_from_payload,
};
use cbx_updater::{GitHubUpdateClient, current_platform_key, download_and_verify_release};

use super::config_persister::ConfigPersister;
use super::{OcrDownloadStatus, UiEvent, UiWakeupSlot, UpdateStatus, trigger_ui_wakeup};

const NATIVE_OCR_WORKER_TIMEOUT: Duration = Duration::from_secs(30);
const UPDATE_CHECK_STARTUP_DELAY: Duration = Duration::from_secs(15);
const UPDATE_CHECK_RETRY_DELAY: Duration = Duration::from_secs(180);
const UPDATE_CHECK_PERIODIC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

pub(super) fn spawn_rapidocr_download(
    manager: OcrPluginManager,
    status_arc: Arc<Mutex<OcrDownloadStatus>>,
    config_arc: Arc<Mutex<AppConfig>>,
    engine: CoreEngineActor,
    config_persister: ConfigPersister,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-rapidocr-download".to_owned())
        .spawn(move || {
            let result =
                download_rapidocr_manifest_and_install(&manager, &status_arc, &ui_tx, &ui_wakeup);
            match result {
                Ok(installed) => {
                    let plugin_id = installed.manifest.id;
                    let mut next_cfg = None;
                    if let Ok(mut cfg) = config_arc.lock() {
                        cfg.active_ocr_plugin = Some(plugin_id);
                        next_cfg = Some(cfg.clone());
                    }
                    if let Some(cfg) = next_cfg {
                        let _ = engine.update_config(cfg);
                    }
                    config_persister.schedule_save(None);
                    if let Ok(mut s) = status_arc.lock() {
                        *s = OcrDownloadStatus::Idle;
                    }
                    let _ = ui_tx.send(UiEvent::ConfigUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                Err(err) => {
                    if let Ok(mut s) = status_arc.lock() {
                        *s = OcrDownloadStatus::Error(err);
                    }
                    let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                    trigger_ui_wakeup(&ui_wakeup);
                }
            }
        })
        .ok();
}

pub(super) fn spawn_manual_update_check(
    channel: UpdateChannel,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-update-check".to_owned())
        .spawn(move || {
            let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
            let next = match client.check_latest(channel) {
                Ok(Some(info)) => UpdateStatus::Available(info),
                Ok(None) => UpdateStatus::UpToDate,
                Err(err) => UpdateStatus::Error(err.to_string()),
            };
            if let Ok(mut s) = status_arc.lock() {
                *s = next;
            }
            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
            trigger_ui_wakeup(&ui_wakeup);
        })
        .ok();
}

pub(super) fn spawn_update_download(
    info: UpdateReleaseInfo,
    staging_dir: PathBuf,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-update-download".to_owned())
        .spawn(move || {
            let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
            let staged = std::env::current_exe()
                .map_err(|err| cbx_model::UpdaterError::Install(err.to_string()))
                .and_then(|current_exe| {
                    download_and_verify_release(
                        &info,
                        &staging_dir,
                        client.public_key_hex(),
                        current_platform_key(),
                        &current_exe,
                    )
                });
            let next = match staged {
                Ok(staged) => UpdateStatus::ReadyToRestart { info, staged },
                Err(err) => UpdateStatus::Error(err.to_string()),
            };
            if let Ok(mut s) = status_arc.lock() {
                *s = next;
            }
            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
            trigger_ui_wakeup(&ui_wakeup);
        })
        .ok();
}

fn download_rapidocr_manifest_and_install(
    manager: &OcrPluginManager,
    status_arc: &Arc<Mutex<OcrDownloadStatus>>,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
) -> Result<InstalledOcrPlugin, String> {
    let mut last_emit = std::time::Instant::now()
        .checked_sub(Duration::from_millis(200))
        .unwrap_or_else(std::time::Instant::now);
    let mut last_stage = "";

    manager
        .install_official_rapidocr_with_progress(|downloaded, total, stage| {
            let now = std::time::Instant::now();
            if stage != last_stage || now.duration_since(last_emit) >= Duration::from_millis(80) {
                last_stage = stage;
                last_emit = now;
                if let Ok(mut s) = status_arc.lock() {
                    *s = OcrDownloadStatus::Downloading {
                        stage: stage.to_owned(),
                        downloaded_bytes: downloaded,
                        total_bytes: total,
                    };
                }
                let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                trigger_ui_wakeup(ui_wakeup);
            }
        })
        .map_err(|err| err.to_string())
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

                platform.system.trim_process_working_set();
                next_sleep = next_periodic_update_delay(is_first_attempt, failed);
                is_first_attempt = false;
            }
        })
        .ok();
}

pub(super) fn spawn_background_maintenance(
    platform: Arc<PlatformBundle>,
    engine: CoreEngineActor,
    config: Arc<Mutex<AppConfig>>,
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
                if let Some(signal) = poll_single_instance_wakeup(&data_dir) {
                    let ev = match signal {
                        SingleInstanceWakeup::Toggle => UiEvent::TogglePanelFromCli,
                        SingleInstanceWakeup::Wake => UiEvent::ActivateExistingInstance,
                    };
                    let _ = ui_tx.send(ev);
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
                    platform.system.trim_process_working_set();
                }
            }
        })
        .ok();
}

pub(super) struct OcrWorkerDeps {
    pub(super) platform: Arc<PlatformBundle>,
    pub(super) engine: CoreEngineActor,
    pub(super) config: Arc<Mutex<AppConfig>>,
    pub(super) plugins_dir: PathBuf,
    pub(super) ocr_in_flight: Arc<Mutex<HashSet<ClipItemId>>>,
    pub(super) ui_tx: Sender<UiEvent>,
    pub(super) ui_wakeup: UiWakeupSlot,
}

pub(super) fn spawn_background_ocr_worker(deps: OcrWorkerDeps, ocr_rx: Receiver<ClipItemId>) {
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
                platform.system.trim_process_working_set();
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
}
